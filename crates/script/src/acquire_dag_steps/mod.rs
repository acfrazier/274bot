//! Step sub-machines and live-demand helpers shared by `AcquireRun`'s `DagExecutor`.

pub(crate) mod batch_bank;
pub(crate) mod craft_step;
pub(crate) mod demand;
pub(crate) mod gather_helpers;
pub(crate) mod gather_step;
pub(crate) mod shop_step;
pub(crate) mod stations;

pub(crate) use self::batch_bank::{BatchBankKind, DagBankStep};
pub(crate) use self::craft_step::DagCraftStep;
pub(crate) use self::gather_step::DagGatherStep;
pub(crate) use self::shop_step::DagShopStep;

pub(crate) enum StepOutcome {
    Pending,
    Done,
    Shortfall,
    CoinsShort { needed: i64 },
}
