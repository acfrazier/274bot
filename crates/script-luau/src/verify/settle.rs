use std::sync::Arc;

use api::identity::RequestId;
use api::quest_progress::{EvidenceStamp, ProgressFlag};
use api::selected::{FactKey, Gap, Knowledge, RunKey, Truth};
use api::snapshot::QuestListStatus;
use script::acquire::seat::AcquireSeatReceipt;
use script::api_combat::{CombatEnd, CombatSummary, ReportEnd};
use script::api_gather::{GatherCounts, GatherEnd};
use script::api_progress::{ProgressPage, QuestProgressRow};
use script::combat::PvpSource;
use script::native::request::NativeKind;
use script::native::seat::SeatResult;
use script::native::seat_rows::SeatStartArgs;
use script::native_shop::KeeperBuyReceipt;
#[cfg(feature = "neural-combat")]
use script::neural_combat::NeuralOutcome;
use serde_json::json;

#[derive(Default)]
pub(crate) struct SettledTick {
    pub(crate) seat_results: Vec<SeatResult>,
    pub(crate) encoded_values: Vec<(RequestId, Vec<u8>)>,
    pub(crate) combat_end: Option<CombatEnd>,
    pub(crate) gather_end: Option<GatherEnd>,
    pub(crate) progress_page: Option<ProgressPage>,
}

pub(crate) fn apply_seat_settlement(
    id: RequestId,
    kind: NativeKind,
    args: &SeatStartArgs,
    settled: &mut SettledTick,
) {
    match kind {
        NativeKind::Combat => settled.combat_end = Some(synthetic_combat_end(id, args)),
        NativeKind::Gather => settled.gather_end = Some(synthetic_gather_end(id)),
        NativeKind::QuestProgress => {
            settled.progress_page = Some(synthetic_progress_page(id, quest_name_arg(args)));
        }
        NativeKind::Acquire => encode_acquire_receipt(id, args, &mut settled.encoded_values),
        NativeKind::Shop => encode_shop_receipt(id, &mut settled.encoded_values),
        _ => {}
    }
}

fn quest_name_arg(args: &SeatStartArgs) -> &str {
    match args {
        SeatStartArgs::QuestProgress { name, .. } => name.as_str(),
        _ => "cook",
    }
}

fn encode_acquire_receipt(
    id: RequestId,
    args: &SeatStartArgs,
    encoded: &mut Vec<(RequestId, Vec<u8>)>,
) {
    let qty = match args {
        SeatStartArgs::Acquire(a) => a.qty,
        _ => 1,
    };
    let receipt = AcquireSeatReceipt {
        ok: true,
        complete: true,
        status: "done".to_owned(),
        held: qty,
        bought: 0,
        deposited: 0,
        steps: 1,
        coins: 0,
        trips: 1,
        reason: None,
    };
    if let Ok(bytes) = script::channel::encode(&json!(receipt)) {
        encoded.push((id, bytes));
    }
}

fn encode_shop_receipt(id: RequestId, encoded: &mut Vec<(RequestId, Vec<u8>)>) {
    let receipt = KeeperBuyReceipt {
        bought: 5,
        held: 5,
        refusal: None,
    };
    if let Ok(bytes) = script::channel::encode(&json!(receipt)) {
        encoded.push((id, bytes));
    }
}

fn synthetic_gather_end(id: RequestId) -> GatherEnd {
    GatherEnd::Stopped {
        token: id.get(),
        counts: GatherCounts {
            yielded: 28,
            dropped: 0,
            deposited: 28,
            trips: 1,
            xp: 700,
        },
    }
}

fn synthetic_combat_end(id: RequestId, args: &SeatStartArgs) -> CombatEnd {
    #[cfg(feature = "neural-combat")]
    if matches!(args, SeatStartArgs::Neural(_)) {
        return CombatEnd::Neural {
            token: id.get(),
            outcome: NeuralOutcome::TargetNpcDead,
            ticks: 42,
            error: None,
        };
    }
    let _ = args;
    CombatEnd::Fought {
        token: id.get(),
        report: CombatSummary {
            end: ReportEnd::Killed,
            reason: None,
            npc_type: 81,
            ticks: 18,
            swings: 6,
            casts: 0,
            damage_taken: 4,
            food: 1,
            prayer_doses: 0,
            boost_doses: 0,
            antifire_doses: 0,
            protect_switches: 0,
            pvp_source: Some(PvpSource::Request),
        },
    }
}

fn synthetic_progress_page(id: RequestId, quest: &str) -> ProgressPage {
    ProgressPage::Done {
        token: id.get(),
        row: Arc::new(QuestProgressRow {
            quest: Arc::from(quest),
            display: Arc::from(quest),
            colour: QuestListStatus::InProgress,
            stage: Knowledge::Known(Arc::from("stage:1")),
            rule: Knowledge::Unknown(Gap {
                code: Arc::from("synthetic"),
                sources: Arc::from([]),
            }),
            complete: Truth::False,
            flags: Arc::from([ProgressFlag {
                flag: FactKey(Arc::from("started")),
                truth: Truth::True,
                count: Some(1),
            }]),
            evidence: EvidenceStamp {
                run: RunKey {
                    slot: 1,
                    run: 1,
                    session: 1,
                },
                tick: 1,
                sequence: 1,
            },
            journal_read: true,
            binding: Arc::from(quest),
            role: Some(Arc::from("solo")),
        }),
    }
}
