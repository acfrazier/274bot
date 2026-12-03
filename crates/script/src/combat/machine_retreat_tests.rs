use super::*;
use crate::native::{ledger, with_test_tick, ActionHandle, HostAction, HostEffect, HostFrame};
use api::hostlog::{Record, Sink};
use api::quest_progress::EvidenceStamp;
use api::selected::{ClientRevision, RunKey};
use api::snapshot::{GameSnapshot, HitmarkView, HitmarksView, StatView, VarpView, WorldStateView};
use api::WorldTile;
use std::cell::RefCell;
use std::sync::Once;
use std::time::Instant;

const HERE: WorldTile = WorldTile {
    x: 3200,
    z: 3200,
    level: 0,
};
const RETREAT: WorldTile = WorldTile { x: 3208, ..HERE };
const RUN: RunKey = RunKey {
    slot: 1,
    run: 1,
    session: 1,
};

fn stamp(tick: u64) -> EvidenceStamp {
    EvidenceStamp {
        run: RUN,
        tick,
        sequence: tick,
    }
}

struct Retreat {
    snapshot: GameSnapshot,
    ledger: Option<Box<ledger::Ledger>>,
    handle: Option<ActionHandle<Combat>>,
}

impl Retreat {
    fn new() -> Self {
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_world(WorldStateView::default());
        snapshot.seed_local_player(crate::quester::families::tests::local_player(HERE));
        snapshot.seed_stats(vec![StatView {
            index: 3,
            name: "Hitpoints".into(),
            effective: 10,
            base: 10,
            xp: 0,
            used: true,
        }]);
        snapshot.seed_varps(
            (api::prayer::PRAYER_VARP0
                ..api::prayer::PRAYER_VARP0 + api::prayer::PRAYER_COUNT as i32)
                .map(|index| VarpView { index, value: 0 })
                .collect(),
        );
        snapshot.seed_inventory(Vec::new(), 28);
        snapshot.seed_equipment(Vec::new());
        snapshot.seed_hitmarks(HitmarksView {
            marks: [HitmarkView {
                value: 0,
                kind: 0,
                cycle: 0,
            }; 4],
            loop_cycle: 0,
        });
        let mut rig = Self {
            snapshot,
            ledger: None,
            handle: None,
        };
        let request = Arc::new(CombatRequest {
            fallback: Fallback::Retreat { tile: RETREAT },
            escape_reserve: Some(EscapeReserve {
                hit: 4,
                interval: 4,
            }),
            ..CombatRequest::default()
        });
        let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
        let tables = CombatTables::build(data).unwrap();
        rig.handle = Some(rig.drive(1, 1, false, |tick, _| {
            tick.actions
                .begin::<Combat>((request, tables, PvpGlobals::fail_closed()), &mut tick.cx)
                .unwrap()
        }));
        rig
    }

    fn drive<R>(
        &mut self,
        tick: u64,
        eligible_ticks: u64,
        hold: bool,
        f: impl FnOnce(&mut crate::native::NativeTick<'_>, Option<&ActionHandle<Combat>>) -> R,
    ) -> R {
        let frame = HostFrame::for_test(
            Some((HERE.x, HERE.z, HERE.level)),
            Some(&self.snapshot),
            None,
            crate::CompiledTick {
                hold,
                ..Default::default()
            },
        );
        let handle = self.handle.as_ref();
        with_test_tick(
            frame,
            stamp(tick),
            ClientRevision::R289,
            (Duration::from_millis(eligible_ticks * 600), Instant::now()),
            &mut self.ledger,
            &mut crate::slot::compiled::TestOutput::default(),
            |native| {
                native.cx.eligible_ticks = eligible_ticks;
                f(native, handle)
            },
        )
    }

    fn poll(
        &mut self,
        tick: u64,
        eligible_ticks: u64,
        hold: bool,
    ) -> Poll<Result<CombatReport, ActionError>> {
        self.drive(tick, eligible_ticks, hold, |native, handle| {
            native.actions.poll(handle.unwrap(), &mut native.cx)
        })
    }

    fn ledger(&mut self) -> &mut ledger::Ledger {
        self.ledger.as_deref_mut().unwrap()
    }

    fn take_walk(&mut self) -> HostAction {
        let outbox = self.ledger().test_outbox_mut();
        assert_eq!(outbox.len(), 1);
        let mut action = outbox.pop().unwrap();
        let HostEffect::Walk(walk) = &action.effect else {
            panic!("expected a retreat walk");
        };
        assert_eq!((walk.target, walk.radius), (RETREAT, 1));
        action.release_custody();
        action
    }

    fn post(&mut self, walk: &HostAction, tick: u64, end: WalkEnd, detail: Option<&str>) {
        self.ledger().walk = Some(WalkReceipt {
            request_id: walk.request_id.get(),
            evidence: stamp(tick),
            goal: None,
            end,
            blocked: None,
            detail: detail.map(Arc::from),
            refusal: None,
            assessment: None,
            escape: None,
            prereq_allow: None,
        });
    }

    fn last_detail(&self) -> Option<Arc<str>> {
        self.handle
            .as_ref()
            .unwrap()
            .inspect(|combat| {
                combat
                    .retreat
                    .as_ref()?
                    .recovery
                    .last_receipt()?
                    .detail
                    .clone()
            })
            .flatten()
    }
}

thread_local! {
    static RETREAT_FAILURE: RefCell<Option<String>> = const { RefCell::new(None) };
}

struct RetreatLog;
impl Sink for RetreatLog {
    fn record(&self, record: &Record<'_>) {
        if let Some(detail) = record.message.strip_prefix("combat retreat failed: ") {
            RETREAT_FAILURE.with(|captured| *captured.borrow_mut() = Some(detail.to_owned()));
        }
    }
}

#[test]
fn retreat_receipt_or_timeout_allows_one_new_sixty_tick_attempt() {
    if !api::test_support::game_data_available() {
        return;
    }
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| assert!(api::hostlog::install_sink(&RetreatLog)));
    for (first_failure, detail) in [(4, Some("first gate blocked")), (62, None)] {
        let mut rig = Retreat::new();
        assert!(rig.poll(2, 2, false).is_pending());
        let first = rig.take_walk();
        if let Some(detail) = detail {
            rig.post(&first, first_failure, WalkEnd::Blocked, Some(detail));
        } else {
            assert!(rig
                .poll(first_failure - 1, first_failure - 1, false)
                .is_pending());
            assert!(first.live(), "the first attempt has not reached 60 ticks");
        }
        assert!(rig.poll(first_failure, first_failure, false).is_pending());
        assert!(rig.ledger().test_outbox().is_empty());
        assert_eq!(
            rig.last_detail().as_deref(),
            Some(detail.unwrap_or("retreat walk timed out after 60 ticks"))
        );
        if detail.is_none() {
            assert!(!first.live(), "an expired request must lose host authority");
        }

        let retry_tick = first_failure + 1;
        assert!(rig.poll(retry_tick, retry_tick, false).is_pending());
        let retry = rig.take_walk();
        assert_ne!(retry.request_id, first.request_id);
        assert!(rig
            .poll(retry_tick + 59, retry_tick + 59, false)
            .is_pending());
        assert!(retry.live(), "the fresh walk has its own full window");
        let end_tick = retry_tick + 60;
        rig.post(
            &retry,
            end_tick,
            WalkEnd::Failed,
            Some("second gate locked"),
        );
        let Poll::Ready(Ok(report)) = rig.poll(end_tick, end_tick, false) else {
            panic!("the fresh retreat's failure must finish combat");
        };
        assert_eq!(report.end, CombatEnd::Aborted(AbortReason::RetreatFailed));
        RETREAT_FAILURE.with(|captured| {
            assert_eq!(
                captured.borrow_mut().take().as_deref(),
                Some("second gate locked")
            );
        });
        assert!(rig.ledger().test_outbox().is_empty());
    }
}

#[test]
fn an_unsent_held_retreat_reissues_without_spending_the_fresh_attempt() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut rig = Retreat::new();
    assert!(rig.poll(2, 2, false).is_pending());
    let first_id = rig.ledger().test_outbox()[0].request_id;
    rig.ledger().test_outbox_mut().clear(); // Held dispatcher dropped it before take.
    assert!(rig.poll(90, 2, true).is_pending());
    assert!(rig.ledger().test_outbox().is_empty());
    assert!(rig.poll(100, 2, false).is_pending());
    let replay = rig.take_walk();
    assert_ne!(replay.request_id, first_id);
    rig.post(&replay, 101, WalkEnd::Blocked, Some("retreat obstructed"));
    assert!(rig.poll(101, 3, false).is_pending());
    assert!(rig.poll(200, 3, true).is_pending());
    assert_eq!(rig.last_detail().as_deref(), Some("retreat obstructed"));
    assert!(rig.ledger().test_outbox().is_empty());
    assert!(rig.poll(201, 3, false).is_pending());
    let retry = rig.take_walk();
    assert_ne!(retry.request_id, replay.request_id);
    assert!(rig.poll(260, 62, false).is_pending());
    assert!(retry.live());
    let Poll::Ready(Ok(report)) = rig.poll(261, 63, false) else {
        panic!("the second actual attempt must exhaust the allowance");
    };
    assert_eq!(report.end, CombatEnd::Aborted(AbortReason::RetreatFailed));
    assert!(rig.ledger().test_outbox().is_empty());
}

#[test]
fn retreat_user_input_and_death_end_the_initial_attempt() {
    if !api::test_support::game_data_available() {
        return;
    }
    for (end, detail) in [
        (WalkEnd::UserInput, None),
        (WalkEnd::Failed, Some("died at the retreat tile")),
    ] {
        let mut rig = Retreat::new();
        assert!(rig.poll(2, 2, false).is_pending());
        let first = rig.take_walk();
        rig.post(&first, 3, end, detail);
        match rig.poll(3, 3, false) {
            Poll::Ready(Err(ActionError::UserInput)) if detail.is_none() => {}
            Poll::Ready(Ok(report)) if detail.is_some() => assert_eq!(report.end, CombatEnd::Died),
            result => panic!("the terminal must not wait for another attempt: {result:?}"),
        }
        assert!(rig.ledger().test_outbox().is_empty());
    }
}
