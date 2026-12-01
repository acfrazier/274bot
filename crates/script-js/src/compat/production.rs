//! Shared Make-X selection/count sequencing and the compat `ChatDialog`
//! family.
//!
//! Chat `make_products` already posts the Make/Smelt quantity buttons.
//! `ChatDialog.makeX` must click the posted Make-X control, wait the real
//! count-dialog latch, send one Answer-Count, wait the dialog closed, then
//! wait the make-menu to drop. `ChatDialog.make` presses the largest fixed
//! quantity and waits the modal to change; `chooseOption` answers the
//! matching option and `continue` presses Continue, each waiting the page to
//! move. The anvil panel is a
//! distinct main-modal TYPE_INV with Make-N ops: `makeFromPanelMax` presses
//! the largest posted Make-N on the matched row and `makeFromPanel` the named
//! op (else the first posted one). JavaScript starts one
//! machine per call and awaits its boolean — it does not pick a product,
//! wait one tick and guess the count dialog is open.

mod compat {
    use crate::machine::{Begin, Cx, Family, Step};
    use crate::scene::observed::{self, ItemRow, MakeProduct, Scene, Text};
    use script::interact::InteractReq;
    use script::production::{MakeXCore, MakeXProduct, MakeXSelection, MakeXStep};
    use serde::Deserialize;
    use serde_json::Value;

    /// Frozen anvil panel modal-change wait.
    pub const PANEL_WAIT_MS: u64 = 5_000;
    /// Frozen `ChatDialog.make` / `chooseOption` modal-change wait.
    pub const MODAL_WAIT_MS: u64 = 3_000;
    /// Ten observed ticks cover the page change and delayed product receipt
    /// without using a wall-clock timeout.
    const MAKE_ONE_WAIT_TICKS: u64 = 10;

    // Open compat-track wait debt: Make-X retains 3s/3s/5s wall-clock waits,
    // like the queued WaitChoiceAck and Main-doc 3000ms waits. The compat
    // track must count them in observed ticks; this adapter proof does not
    // fix them. Native Quester waits already use observed ticks.
    const COUNT_OPEN_MS: u64 = 3_000;
    const COUNT_CLOSE_MS: u64 = 3_000;
    const MAKE_MENU_MS: u64 = 5_000;

    impl MakeXProduct for MakeProduct {
        fn object_id(&self) -> i32 {
            self.object_id
        }

        fn make_x_component_id(&self) -> Option<i32> {
            self.buttons
                .iter()
                .find(|button| button.qty == -1 && button.com_id >= 0)
                .map(|button| button.com_id)
        }

        fn fixed_quantity_component_id(&self, quantity: i32) -> Option<i32> {
            let component_id = self
                .buttons
                .iter()
                .find(|button| button.qty == quantity)?
                .com_id;
            (component_id >= 0).then_some(component_id)
        }
    }

    /// The posted facts this module decides from, borrowed from the isolate
    /// scene. A logout forgets the session: only pages posted since login count.
    fn probe(scene: &Scene) -> Probe<'_> {
        let session = scene.since_login();
        Probe {
            ingame: session.ingame().unwrap_or(false),
            login_mark: scene.login_mark(),
            tick: scene.tick(),
            count_dialog_open: session.count_dialog_open().unwrap_or(false),
            main_modal_id: session.main_modal_id().unwrap_or(-1),
            chat_modal_id: session.chat_modal_id(),
            chat_continue: session.chat_continue().unwrap_or(false),
            chat_options: session.chat_options().map_or(&[], Vec::as_slice),
            make_products: session.make_products().map_or(&[], Vec::as_slice),
            inventory: session.inv().map(Vec::as_slice),
            main_make: session
                .main_make()
                .and_then(Option::as_ref)
                .map(Vec::as_slice),
        }
    }

    /// The `ChatDialog` method.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub(crate) enum Kind {
        Make,
        MakeOne,
        MakeX,
        MakeFromPanel,
        MakeFromPanelMax,
        ChooseOption,
        Continue,
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Phase {
        MakeX,
        /// Anvil Make-N sent; waiting the main modal identity to leave `before`.
        WaitPanel {
            before: i32,
        },
        /// Make-N button sent; waiting the chat (else main) modal to change.
        WaitModal {
            chat: bool,
            before: i32,
        },
        /// Make-1 sent; waiting for a changed page and exactly one product receipt.
        WaitMakeOne {
            chat: bool,
            before: i32,
            product_id: i32,
            product_name: String,
            before_count: i64,
            login_mark: u64,
            deadline_tick: u64,
        },
        /// Option answered or Continue pressed; waiting the chat modal to change
        /// or offer Continue.
        WaitChoice {
            before: Option<i32>,
        },
    }

    #[derive(Deserialize)]
    pub(crate) struct ChatArgs {
        kind: Kind,
        /// The product / option / panel row text; absent picks the first.
        #[serde(default, rename = "match")]
        match_name: Option<String>,
        #[serde(default)]
        count: Value,
        /// `makeFromPanel`'s op label; absent presses the first posted op.
        #[serde(default)]
        op: Option<String>,
    }

    /// One `ChatDialog` make or option call.
    pub struct ChatDialog {
        phase: Phase,
        make_x: MakeXCore,
    }

    impl Family for ChatDialog {
        const NAME: &'static str = "chat-dialog";
        /// One chat dialog: a new call replaces the one in flight.
        const EXCLUSIVE: bool = true;
        type Args = ChatArgs;
        type Output = bool;

        fn begin(args: ChatArgs, cx: &mut Cx<'_>) -> Begin<Self> {
            let match_name = args.match_name.unwrap_or_default();
            observed::with(|scene| {
                let probe = probe(scene);
                match args.kind {
                    Kind::Make => begin_make(&probe, &match_name, cx),
                    Kind::MakeOne => begin_make_one(&probe, &match_name, cx),
                    Kind::ChooseOption => begin_choose(&probe, &match_name, cx),
                    Kind::Continue => begin_continue(&probe, cx),
                    // Make-X and the anvil panel stop at once when not in game.
                    _ if !probe.ingame => Begin::Done(false),
                    Kind::MakeX => begin_make_x(&probe, match_name.trim(), &args.count, cx),
                    Kind::MakeFromPanel => begin_panel(&probe, &match_name, args.op.as_deref(), cx),
                    Kind::MakeFromPanelMax => begin_panel_max(&probe, match_name.trim(), cx),
                }
            })
        }

        fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
            observed::with(|scene| self.step_on(&probe(scene), cx))
        }
    }

    struct Probe<'a> {
        ingame: bool,
        login_mark: u64,
        tick: Option<u64>,
        count_dialog_open: bool,
        main_modal_id: i32,
        /// `None` until a chat modal id was posted (the frozen `undefined`).
        chat_modal_id: Option<i32>,
        chat_continue: bool,
        chat_options: &'a [String],
        make_products: &'a [MakeProduct],
        inventory: Option<&'a [ItemRow]>,
        /// `None` = the main skill-multi panel was not decoded this rebuild.
        main_make: Option<&'a [ItemRow]>,
    }

    impl Probe<'_> {
        /// `reader.modals()`: the chat and main modal ids, `-1` when unposted.
        fn chat_modal(&self) -> i32 {
            self.chat_modal_id.unwrap_or(-1)
        }

        /// Match posted names when available: content can create a different
        /// inventory id than the UI product row reports.
        fn inventory_count(&self, object_id: i32, product_name: &str) -> Option<i64> {
            self.inventory.map(|rows| {
                rows.iter()
                    .filter(|row| {
                        let name = row.name_or_empty();
                        if name.is_empty() {
                            row.id == object_id
                        } else {
                            name.eq_ignore_ascii_case(product_name)
                        }
                    })
                    .map(|row| i64::from(row.count.max(0)))
                    .sum()
            })
        }
    }

    /// Frozen JS `a.toLowerCase().includes(b)`.
    fn contains_ci(hay: &str, want: &str) -> bool {
        hay.to_lowercase().contains(want)
    }

    /// A whole JS number, which reaches Rust as a float beyond int32.
    fn whole(value: &Value) -> Option<i64> {
        value.as_i64().or_else(|| {
            value
                .as_f64()
                .filter(|n| n.fract() == 0.0)
                .map(|n| n as i64)
        })
    }

    fn run(phase: Phase, window: u64, cx: &mut Cx<'_>) -> Begin<ChatDialog> {
        cx.clock().arm(window);
        Begin::Run(ChatDialog {
            phase,
            make_x: MakeXCore::new(),
        })
    }

    /// Frozen `ChatDialog.make`: the product containing `match` (else the
    /// first), its largest fixed quantity (first of equals), then the modal
    /// change.
    fn begin_make(probe: &Probe<'_>, match_name: &str, cx: &mut Cx<'_>) -> Begin<ChatDialog> {
        let want = match_name.to_lowercase();
        let product = if want.is_empty() {
            probe.make_products.first()
        } else {
            probe
                .make_products
                .iter()
                .find(|p| contains_ci(&p.name, &want))
        };
        let button = product.and_then(|product| {
            product.buttons.iter().filter(|b| b.qty > 0).fold(
                None,
                |best: Option<&observed::MakeButton>, b| match best {
                    Some(best) if best.qty >= b.qty => Some(best),
                    _ => Some(b),
                },
            )
        });
        let Some(button) = button else {
            return Begin::Done(false);
        };
        let chat = probe.chat_modal() != -1;
        let before = if chat {
            probe.chat_modal()
        } else {
            probe.main_modal_id
        };
        cx.emit(InteractReq::IfButton {
            component_id: button.com_id,
        });
        run(Phase::WaitModal { chat, before }, MODAL_WAIT_MS, cx)
    }

    /// Frozen `ChatDialog.makeOne`: choose the first matching product's Make-1
    /// control and wait for both a page change and its product inventory receipt.
    fn begin_make_one(probe: &Probe<'_>, match_name: &str, cx: &mut Cx<'_>) -> Begin<ChatDialog> {
        if !probe.ingame {
            return Begin::Done(false);
        }
        let Some(start_tick) = probe.tick else {
            return Begin::Done(false);
        };
        let Some(deadline_tick) = start_tick.checked_add(MAKE_ONE_WAIT_TICKS) else {
            return Begin::Done(false);
        };
        let want = match_name.to_lowercase();
        let product = if want.is_empty() {
            probe.make_products.first()
        } else {
            probe
                .make_products
                .iter()
                .find(|product| contains_ci(&product.name, &want))
        };
        let Some(product) = product else {
            return Begin::Done(false);
        };
        let Some(component_id) = product.fixed_quantity_component_id(1) else {
            return Begin::Done(false);
        };
        let product_id = product.object_id();
        let product_name = product.name.clone();
        let Some(before_count) = probe.inventory_count(product_id, &product_name) else {
            return Begin::Done(false);
        };
        let chat = probe.chat_modal() != -1;
        let before = if chat {
            probe.chat_modal()
        } else {
            probe.main_modal_id
        };
        cx.emit(InteractReq::IfButton { component_id });
        Begin::Run(ChatDialog {
            phase: Phase::WaitMakeOne {
                chat,
                before,
                product_id,
                product_name,
                before_count,
                login_mark: probe.login_mark,
                deadline_tick,
            },
            make_x: MakeXCore::new(),
        })
    }

    /// Frozen `ChatDialog.chooseOption`: the option containing `match` (else
    /// the first), answered by its 1-based position.
    fn begin_choose(probe: &Probe<'_>, match_name: &str, cx: &mut Cx<'_>) -> Begin<ChatDialog> {
        if probe.chat_options.is_empty() {
            return Begin::Done(false);
        }
        let want = match_name.to_lowercase();
        let option = if want.is_empty() {
            1
        } else {
            match probe
                .chat_options
                .iter()
                .position(|option| contains_ci(option, &want))
            {
                Some(index) => index as i32 + 1,
                None => return Begin::Done(false),
            }
        };
        cx.emit(InteractReq::Answer { option });
        let before = probe.chat_modal_id;
        run(Phase::WaitChoice { before }, MODAL_WAIT_MS, cx)
    }

    /// Frozen `ChatDialog.continue` (`api/ui/dialogue/ChatDialog.ts:175-182`):
    /// no posted Continue button sends nothing and answers false (`:177`, the
    /// adapter's `continueDialog`, `ClientAdapter.ts:1747-1754`); else press it
    /// and wait the chat modal to change or offer Continue again (`:181`).
    fn begin_continue(probe: &Probe<'_>, cx: &mut Cx<'_>) -> Begin<ChatDialog> {
        if !probe.chat_continue {
            return Begin::Done(false);
        }
        let before = probe.chat_modal_id;
        cx.emit(InteractReq::ContinueDialog { component_id: None });
        run(Phase::WaitChoice { before }, MODAL_WAIT_MS, cx)
    }

    fn begin_make_x(
        probe: &Probe<'_>,
        match_name: &str,
        count: &Value,
        cx: &mut Cx<'_>,
    ) -> Begin<ChatDialog> {
        if match_name.is_empty() {
            return Begin::Done(false);
        }
        let want = match_name.to_ascii_lowercase();
        let Some(object_id) = probe
            .make_products
            .iter()
            .find(|product| product.name.to_ascii_lowercase().contains(&want))
            .map(|product| product.object_id)
        else {
            return Begin::Done(false);
        };
        let count = whole(count)
            .and_then(|n| i32::try_from(n).ok())
            .filter(|n| *n >= 0);
        let mut make_x = MakeXCore::new();
        let component_id = match make_x.select(Some(probe.make_products), object_id, count) {
            MakeXSelection::MenuMissing => return Begin::Done(false),
            MakeXSelection::MissingButton => {
                return Begin::Refuse("missing Make-X button".into());
            }
            MakeXSelection::InvalidCount => return Begin::Done(false),
            MakeXSelection::Click { component_id } => component_id,
        };
        cx.emit(InteractReq::IfButton { component_id });
        cx.clock().arm(COUNT_OPEN_MS);
        Begin::Run(ChatDialog {
            phase: Phase::MakeX,
            make_x,
        })
    }

    fn begin_panel_max(probe: &Probe<'_>, match_name: &str, cx: &mut Cx<'_>) -> Begin<ChatDialog> {
        let Some(rows) = probe.main_make else {
            return Begin::Refuse("missing anvil panel".into());
        };
        if match_name.is_empty() {
            return Begin::Done(false);
        }
        let want = match_name.to_ascii_lowercase();
        let Some(row) = rows
            .iter()
            .find(|row| row.name_or_empty().to_ascii_lowercase().contains(&want))
        else {
            return Begin::Done(false);
        };
        let Some((index, _)) = largest_make_op(&row.ops) else {
            return Begin::Done(false);
        };
        cx.emit(InteractReq::MakePanel {
            id: row.id,
            slot: row.slot_or_unset(),
            component: row.component_or_unset(),
            operation: (index + 1) as i32,
        });
        let before = probe.main_modal_id;
        run(Phase::WaitPanel { before }, PANEL_WAIT_MS, cx)
    }

    /// Frozen `ChatDialog.makeFromPanel(match, op?)`: the first named row whose
    /// name contains `match`, the op equal to `op` (case-folded) or else the first
    /// posted op, then the main modal change.
    fn begin_panel(
        probe: &Probe<'_>,
        match_name: &str,
        op: Option<&str>,
        cx: &mut Cx<'_>,
    ) -> Begin<ChatDialog> {
        let Some(rows) = probe.main_make else {
            return Begin::Refuse("missing anvil panel".into());
        };
        let want = match_name.to_lowercase();
        let Some(row) = rows.iter().find(|row| {
            row.name
                .as_deref()
                .is_some_and(|name| contains_ci(name, &want))
        }) else {
            return Begin::Done(false);
        };
        let op = op.map(str::to_lowercase);
        let index = row.ops.iter().position(|posted| match &op {
            Some(op) => posted.to_lowercase() == *op,
            None => !posted.is_empty(),
        });
        let Some(index) = index else {
            return Begin::Done(false);
        };
        cx.emit(InteractReq::MakePanel {
            id: row.id,
            slot: row.slot_or_unset(),
            component: row.component_or_unset(),
            operation: (index + 1) as i32,
        });
        let before = probe.main_modal_id;
        run(Phase::WaitPanel { before }, PANEL_WAIT_MS, cx)
    }

    impl ChatDialog {
        fn step_on(&mut self, probe: &Probe<'_>, cx: &mut Cx<'_>) -> Step<bool> {
            let timed_out =
                !matches!(&self.phase, Phase::WaitMakeOne { .. }) && cx.clock().bound_reached();
            match &self.phase {
                // The frozen modal waits read the modal ids only: a logout that
                // clears them ends the wait as a change.
                Phase::WaitModal { chat, before } => {
                    let now = if *chat {
                        probe.chat_modal()
                    } else {
                        probe.main_modal_id
                    };
                    done_or_wait(now != *before, timed_out)
                }
                Phase::WaitMakeOne {
                    chat,
                    before,
                    product_id,
                    product_name,
                    before_count,
                    login_mark,
                    deadline_tick,
                } => {
                    if !probe.ingame || probe.login_mark != *login_mark {
                        return Step::Done(false);
                    }
                    let now = if *chat {
                        probe.chat_modal()
                    } else {
                        probe.main_modal_id
                    };
                    let receipt = probe
                        .inventory_count(*product_id, product_name)
                        .is_some_and(|count| count.checked_sub(*before_count) == Some(1));
                    let timed_out = probe.tick.is_some_and(|tick| tick >= *deadline_tick);
                    done_or_wait(now != *before && receipt, timed_out)
                }
                Phase::WaitChoice { before } => done_or_wait(
                    probe.chat_modal_id != *before || probe.chat_continue,
                    timed_out,
                ),
                _ if !probe.ingame => Step::Done(false),
                Phase::MakeX => match self.make_x.step(
                    probe.count_dialog_open,
                    !probe.make_products.is_empty(),
                    timed_out,
                ) {
                    MakeXStep::Wait => Step::Wait,
                    MakeXStep::AnswerCount { value } => {
                        cx.clock().arm(COUNT_CLOSE_MS);
                        cx.emit(InteractReq::AnswerCount { value });
                        Step::Wait
                    }
                    MakeXStep::WaitMenuClose => {
                        cx.clock().arm(MAKE_MENU_MS);
                        Step::Wait
                    }
                    MakeXStep::Complete => Step::Done(true),
                    MakeXStep::TimedOut(_) => Step::Done(false),
                },
                Phase::WaitPanel { before } => {
                    done_or_wait(probe.main_modal_id != *before, timed_out)
                }
            }
        }
    }

    /// The frozen wait order: the condition, then the timeout.
    fn done_or_wait(settled: bool, timed_out: bool) -> Step<bool> {
        if settled {
            Step::Done(true)
        } else if timed_out {
            Step::Done(false)
        } else {
            Step::Wait
        }
    }

    /// The 0-based op index and parsed quantity of the largest posted Make-N
    /// label. A Make op without digits counts as 1. Missing Make controls
    /// refuse rather than inventing an index.
    pub fn largest_make_op(ops: &[Text]) -> Option<(usize, i32)> {
        let mut best: Option<(usize, i32)> = None;
        for (index, op) in ops.iter().enumerate() {
            if op.is_empty() {
                continue;
            }
            if !op.to_ascii_lowercase().contains("make") {
                continue;
            }
            let qty = op
                .chars()
                .filter(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<i32>()
                .unwrap_or(1);
            let qty = if qty < 1 { 1 } else { qty };
            match best {
                Some((_, best_qty)) if qty <= best_qty => {}
                _ => best = Some((index, qty)),
            }
        }
        best
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        use crate::scene::observed::MakeButton;
        use crate::scene::task_clock::InstantTaskClock;

        use std::time::{Duration, Instant};

        fn product_with_id(object_id: i32, name: &str, buttons: &[(i32, i32)]) -> MakeProduct {
            MakeProduct {
                object_id,
                name: name.into(),
                buttons: buttons
                    .iter()
                    .map(|(qty, com_id)| MakeButton {
                        qty: *qty,
                        com_id: *com_id,
                    })
                    .collect(),
            }
        }

        fn probe<'a>(
            products: &'a [MakeProduct],
            main_make: Option<&'a [ItemRow]>,
            count_open: bool,
            main_modal: i32,
        ) -> Probe<'a> {
            Probe {
                ingame: true,
                login_mark: 0,
                tick: Some(1),
                count_dialog_open: count_open,
                main_modal_id: main_modal,
                chat_modal_id: Some(-1),
                chat_continue: false,
                chat_options: &[],
                make_products: products,
                inventory: Some(&[]),
                main_make,
            }
        }

        /// One step: `None` while it waits, else the verdict; plus the ops.
        fn step(
            m: &mut ChatDialog,
            clock: &mut InstantTaskClock,
            probe: &Probe<'_>,
        ) -> (Option<bool>, Vec<InteractReq>) {
            let mut ops = Vec::new();
            let out = match m.step_on(probe, &mut Cx::test(&mut ops, clock, None)) {
                Step::Wait => None,
                Step::Done(ok) => Some(ok),
                _ => panic!("chat-dialog neither calls back nor fails"),
            };
            (out, ops)
        }

        #[test]
        fn make_x_adapter_keeps_the_frozen_count_and_menu_waits() {
            let products = [product_with_id(1737, "Ball of wool", &[(-1, 8875)])];
            let mut at = probe(&products, None, false, -1);
            let mut ops = Vec::new();
            let mut clock = InstantTaskClock::new();
            let before = Instant::now();
            let Begin::Run(mut machine) = begin_make_x(
                &at,
                "wool",
                &serde_json::json!(6),
                &mut Cx::test(&mut ops, &mut clock, None),
            ) else {
                panic!("the posted Make-X row must begin its count-dialog wait");
            };
            let deadline = clock.deadline.expect("the count-open wait is armed");
            assert!(deadline >= before + Duration::from_millis(COUNT_OPEN_MS));
            assert!(deadline <= Instant::now() + Duration::from_millis(COUNT_OPEN_MS));

            at.count_dialog_open = true;
            let before = Instant::now();
            assert_eq!(
                step(&mut machine, &mut clock, &at),
                (None, vec![InteractReq::AnswerCount { value: 6 }])
            );
            let deadline = clock.deadline.expect("the count-close wait is armed");
            assert!(deadline >= before + Duration::from_millis(COUNT_CLOSE_MS));
            assert!(deadline <= Instant::now() + Duration::from_millis(COUNT_CLOSE_MS));

            at.count_dialog_open = false;
            let before = Instant::now();
            assert_eq!(step(&mut machine, &mut clock, &at), (None, vec![]));
            let deadline = clock.deadline.expect("the menu-close wait is armed");
            assert!(deadline >= before + Duration::from_millis(MAKE_MENU_MS));
            assert!(deadline <= Instant::now() + Duration::from_millis(MAKE_MENU_MS));
        }
    }
}

pub use compat::ChatDialog;
