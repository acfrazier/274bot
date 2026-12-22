use crate::acquire::dag::DagPlan;
use crate::acquire::test_fixture::fixture_world;
use crate::acquire::{
    AcquireRequest, BankChoice, BankStage, CloseBank, CoinPolicy, PlannedDag, VendorChoice,
};
use crate::native::WalkOptions;
use api::quest_progress::EvidenceStamp;
use api::selected::RunKey;
use std::sync::Arc;

pub(super) const RUN: RunKey = RunKey {
    slot: 1,
    run: 1,
    session: 1,
};

pub(super) fn evidence() -> EvidenceStamp {
    EvidenceStamp {
        run: RUN,
        tick: 20,
        sequence: 20,
    }
}

pub(super) fn request() -> AcquireRequest {
    AcquireRequest {
        needs: Arc::from([]),
        deposit: None,
        bank: BankChoice {
            bank: None,
            explicit: None,
            required: false,
        },
        stage: BankStage::Planned,
        partial_ok: false,
        close: CloseBank::Close,
        vendor: VendorChoice::None,
        coins: CoinPolicy::None,
        walk: WalkOptions::default(),
        required_after: evidence(),
    }
}

pub(super) fn planned() -> PlannedDag {
    PlannedDag {
        plan: DagPlan {
            steps: Box::new([]),
            initial_withdrawals: Box::new([]),
            coin_reserve: 0,
            peak_working_slots: 0,
            trips: 1,
            est_ticks: 0,
        },
        data: None,
        recipes: fixture_world().recipes,
        gather: None,
    }
}
