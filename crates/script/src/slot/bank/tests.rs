use super::*;
use crate::bank::request::{BankSeatArgs, BankSeatOperation, DEPOSIT_MATCH_HOOK_MATCH};
use crate::ctx::test_support::NullDriver;
use crate::interact::InteractReq;
use crate::native::request::NativeKind;
use crate::native::seat_rows::{
    DecodedSeatBatch, QueuedSeatBatch, SeatDecisionInput, SeatStartArgs, SeatStartInput,
};
use crate::native::{HostEffect, InteractionReceipt};
use crate::surface::test_support::{StubSurfaceCard, StubSurfaceFactory, StubSurfaceHandle};
use crate::surface::{SurfaceReady, SurfaceStart};
use api::obj_names::ItemDefView;
use api::quest_progress::EvidenceStamp;
use api::snapshot::{GameSnapshot, ItemActionFamily, ItemContainer, ItemView};
use serde_json::json;

struct BankRun {
    slot: SlotScript,
    surface: StubSurfaceHandle,
    snapshot: GameSnapshot,
    tick: u64,
}

impl BankRun {
    fn new() -> Self {
        let world = crate::acquire::test_fixture::fixture_world();
        let factory = Arc::new(StubSurfaceFactory::new());
        let mut slot = SlotScript::new();
        slot.bind_incarnation(1);
        slot.bind_surface_factory(factory.clone());
        slot.start_surface(SurfaceStart {
            card: Arc::new(StubSurfaceCard),
            settings_bag: None,
            game_data: Some(world.data),
            named_banks: world.banks,
            loadouts: Arc::from([]),
            wilderness_rules: crate::surface::no_wilderness(),
        })
        .expect("start bank surface");
        let surface = factory.last_run().expect("surface");
        surface.set_readiness(SurfaceReady::Ready);
        assert_eq!(slot.poll_start(), StartPoll::Settled(StartOutcome::Ready));
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_inventory(Vec::new(), 28);
        snapshot.seed_bank_observation(5382, 7, Some(Vec::new()), Vec::new());
        Self {
            slot,
            surface,
            snapshot,
            tick: 10,
        }
    }

    fn frame(&mut self, poll: impl FnOnce(&mut SlotScript, &mut ScriptCtx<'_>)) {
        poll(
            &mut self.slot,
            &mut ScriptCtx {
                driver: &mut NullDriver::default(),
                tick: self.tick,
                here: Some((3185, 3436, 0)),
                walk: None,
                walk_with: None,
                inv: None,
                snapshot: Some(&self.snapshot),
                obj_names: None,
                compiled: Default::default(),
            },
        );
    }

    fn start(&mut self, raw: u64, request: BankSeatArgs) {
        let run = self.slot.seat.as_ref().expect("seat").run();
        self.drain(
            vec![SeatStartInput {
                id: RequestId::isolate(raw).expect("id"),
                parent: None,
                run: run.run,
                session: run.session,
                kind: NativeKind::BankPlan,
                args: SeatStartArgs::Bank(request),
            }],
            Vec::new(),
        );
    }

    fn drain(&mut self, starts: Vec<SeatStartInput>, decisions: Vec<SeatDecisionInput>) {
        self.surface.queue_seat_batches([QueuedSeatBatch {
            generation: 0,
            observed_walk_outcome_seq: 0,
            batch: DecodedSeatBatch {
                consumed_terminal_seq: self.slot.seat_result_seq(),
                starts,
                decisions,
                cancels: Vec::new(),
                mirror_revokes: Vec::new(),
                reqs: Vec::new(),
            },
            machine_events: Vec::new(),
            held_waits: Default::default(),
            held_fold: false,
        }]);
        self.slot.drain_host_interacts(None);
        assert!(self.slot.bank_input_pending());
        self.frame(|slot, ctx| {
            slot.on_seat_answer(ctx);
        });
        assert!(!self.slot.bank_input_pending());
    }

    fn answer(&mut self, name: &str, id: i32, hit: bool) {
        let of = RequestId::isolate(1).expect("id");
        let prompt = self
            .slot
            .seat
            .as_ref()
            .expect("seat")
            .prompt_payload(of)
            .expect("match");
        assert_eq!(
            crate::channel::decode(&prompt.args).unwrap(),
            json!([name, f64::from(id)])
        );
        self.drain(
            Vec::new(),
            vec![SeatDecisionInput {
                of,
                sequence: prompt.seq,
                answer: crate::channel::encode(&json!(hit)).unwrap(),
            }],
        );
    }

    fn click(&mut self) -> InteractReq {
        let action = self.slot.take_native_action().expect("click this frame");
        let authority = action.authority();
        self.slot.complete_native_interaction(
            &authority,
            InteractionReceipt {
                request_id: action.request_id.get(),
                evidence: EvidenceStamp {
                    run: authority.run(),
                    tick: self.tick,
                    sequence: self.tick,
                },
                accepted: true,
                chat_since: 0,
            },
        );
        let HostEffect::Interaction(request) = action.effect else {
            panic!("expected interaction")
        };
        request
    }

    fn pack(&mut self, items: &[(i32, &str)]) {
        let rows = items
            .iter()
            .enumerate()
            .map(|(slot, &(id, name))| ItemView {
                def: ItemDefView {
                    id,
                    name: Some(name.into()),
                    stackable: false,
                    members: false,
                    base_value: 1,
                    noted: false,
                    certificate_link: -1,
                    certificate_template: -1,
                },
                container: ItemContainer::Inventory,
                action_family: ItemActionFamily::Held,
                slot: slot as i32,
                count: 1,
                actions: Vec::new(),
                component_id: 3214,
            });
        self.snapshot.seed_inventory(rows.clone().collect(), 28);
        let side = rows.map(|row| ItemView {
            container: ItemContainer::BankSide,
            action_family: ItemActionFamily::Component,
            actions: vec![None, None, None, Some("Deposit All".into())],
            component_id: 5064,
            ..row
        });
        self.snapshot
            .seed_bank_observation(5382, 7, Some(Vec::new()), side.collect());
    }
}

#[test]
fn bank_close_emits_on_admission_and_settles_before_the_reply_tick_posts() {
    let mut run = BankRun::new();
    run.frame(SlotScript::on_game_tick);
    run.start(1, BankSeatArgs::new(BankSeatOperation::Close));
    assert!(matches!(run.click(), InteractReq::Close));
    run.snapshot.seed_bank_observation(-1, 8, None, Vec::new());
    run.tick += 1;
    let mut posted = None;
    run.frame(|slot, ctx| {
        slot.on_game_tick_posted(ctx, |slot| posted = Some(slot.seat_result_seq()))
    });
    assert_eq!(posted, Some(1));
}

#[test]
fn bank_deposit_matches_each_item_once_across_clicks_and_rechecks_positions() {
    let mut run = BankRun::new();
    let keep = (2347, "Hammer");
    let ore = (440, "Iron ore");
    let coal = (453, "Coal");
    run.pack(&[keep, keep, ore, ore, coal]);
    let mut request = BankSeatArgs::new(BankSeatOperation::DepositMatch);
    request.hooks_present = DEPOSIT_MATCH_HOOK_MATCH;
    run.start(1, request);
    run.answer("Hammer", 2347, false);
    run.answer("Iron ore", 440, true);
    assert!(matches!(
        run.click(),
        InteractReq::InvButton {
            id: 440,
            slot: 2,
            ..
        }
    ));
    run.pack(&[keep, ore, coal]);
    run.tick += 1;
    run.frame(SlotScript::on_game_tick);
    assert!(matches!(
        run.click(),
        InteractReq::InvButton {
            id: 440,
            slot: 1,
            ..
        }
    ));
    run.pack(&[keep, coal]);
    run.tick += 1;
    run.frame(SlotScript::on_game_tick);
    run.answer("Coal", 453, true);
    assert!(matches!(
        run.click(),
        InteractReq::InvButton {
            id: 453,
            slot: 1,
            ..
        }
    ));
    run.pack(&[keep]);
    run.tick += 1;
    run.frame(SlotScript::on_game_tick);
    assert_eq!(run.slot.seat_result_seq(), 1);
}

#[test]
fn bank_note_mode_skips_only_the_current_sessions_matching_intent() {
    let mut run = BankRun::new();
    let mut request = BankSeatArgs::new(BankSeatOperation::SetNoteMode);
    run.start(1, request.clone());
    assert_eq!(run.slot.seat_result_seq(), 1);
    assert!(!run.slot.has_native_actions());
    request.note_mode = true;
    run.start(2, request.clone());
    assert!(matches!(run.click(), InteractReq::SetNoteMode { on: true }));
    run.tick += 1;
    run.frame(SlotScript::on_game_tick);
    run.start(3, request.clone());
    assert_eq!(run.slot.seat_result_seq(), 3);
    assert!(!run.slot.has_native_actions());
    run.snapshot.seed_bank_observation(-1, 7, None, Vec::new());
    run.snapshot
        .seed_bank_observation(5382, 8, Some(Vec::new()), Vec::new());
    run.start(4, request);
    assert!(matches!(run.click(), InteractReq::SetNoteMode { on: true }));
}
