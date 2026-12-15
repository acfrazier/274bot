//! Typed seat arguments and receipts for host-generic `api.acquire` / `api.can_acquire`.

use super::{
    dag, plan, AcquireMethod, AcquireRequest, AcquireVerdict, BankChoice, BankStage, CloseBank,
    CoinPolicy, FetchOptions, Need, NeedKind, Presence, SourceSet, VendorChoice, WorldFacts,
};
use crate::acquire_dag_steps::stations::effective_allow_wilderness;
use crate::native::{ActionContext, WalkOptions};
use api::game_data::SelectedGameData;
use api::snapshot::SnapshotView;
use std::sync::Arc;

/// Typed arguments for a `NativeKind::Acquire` seat request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcquireSeatArgs {
    /// Item alias or display name (e.g. `"iron_bar"`, `"Lobster"`).
    pub item: String,
    /// Final desired held/carried count (`>= 1`).
    pub qty: i32,
    /// Acquisition method filter (`Auto` = full self-sufficient DAG).
    pub method: AcquireMethod,
    /// Per-call walk permissions (`allow_wilderness`, `allow_teleports`, `allow_bank_fetch`).
    pub walk: WalkOptions,
    /// When true (`api.can_acquire`), plan without moving or changing game state.
    pub dry_run: bool,
}

/// Result published back to Luau / script callers on completion.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AcquireSeatReceipt {
    pub ok: bool,
    pub complete: bool,
    pub status: String,
    pub held: i32,
    pub bought: u32,
    pub deposited: u32,
    pub steps: u32,
    pub coins: i64,
    pub trips: u32,
    pub reason: Option<String>,
}

impl AcquireSeatReceipt {
    pub fn refused(reason: impl Into<String>) -> Self {
        Self {
            ok: false,
            complete: false,
            status: "blocked".to_owned(),
            held: 0,
            bought: 0,
            deposited: 0,
            steps: 0,
            coins: 0,
            trips: 0,
            reason: Some(reason.into()),
        }
    }

    pub fn satisfied(held: i32) -> Self {
        Self {
            ok: true,
            complete: true,
            status: "satisfied".to_owned(),
            held,
            bought: 0,
            deposited: 0,
            steps: 0,
            coins: 0,
            trips: 0,
            reason: None,
        }
    }
}

/// Resolve an item name or config alias against `selected` into `(id, display_name)`.
pub fn resolve_item(selected: &SelectedGameData, raw: &str) -> Result<(i32, Arc<str>), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("item name must be non-empty".to_owned());
    }
    let row = selected
        .item_by_alias(trimmed)
        .or_else(|| selected.resolve_item_name(trimmed))
        .ok_or_else(|| format!("unknown item {trimmed:?}"))?;
    let label = row
        .name
        .as_deref()
        .or(row.alias.as_deref())
        .unwrap_or(trimmed);
    Ok((row.id, Arc::from(label)))
}

/// Build an [`AcquireRequest`] from [`AcquireSeatArgs`] and the resolved item.
pub fn build_seat_request(
    args: &AcquireSeatArgs,
    item_id: i32,
    item_name: Arc<str>,
    cx: &ActionContext<'_>,
) -> AcquireRequest {
    let sources = SourceSet::for_method(args.method);
    let coin_sources = SourceSet(sources.0 & SourceSet::PACK.or(SourceSet::BANK).0);
    let need = Need {
        item: item_id,
        name: item_name,
        target: args.qty,
        minimum: args.qty,
        presence: Presence::Carried,
        kind: NeedKind::Required,
        sources,
        alternatives: Arc::from([]),
        fetch: FetchOptions::default(),
    };
    AcquireRequest {
        needs: Arc::from([need]),
        deposit: None,
        bank: BankChoice {
            bank: None,
            explicit: None,
            required: false,
        },
        stage: BankStage::Planned,
        partial_ok: false,
        close: CloseBank::Close,
        vendor: VendorChoice::Nearest,
        coins: CoinPolicy::ForPurchase {
            sources: coin_sources,
        },
        walk: args.walk,
        required_after: cx.evidence(),
    }
}

fn plan_seat_inner(
    args: &AcquireSeatArgs,
    selected: &Arc<SelectedGameData>,
    cx: &ActionContext<'_>,
    snapshot: &SnapshotView<'_>,
) -> Result<(i32, AcquireRequest, AcquireVerdict), String> {
    let (id, name) = resolve_item(selected, &args.item)?;
    let request = build_seat_request(args, id, name, cx);
    let quests = dag::SnapshotQuests {
        data: Some(selected.as_ref()),
        statuses: snapshot.quest_statuses().map(|rows| rows.value),
    };
    let world = WorldFacts {
        data: Some(selected.as_ref()),
        owned_data: Some(selected),
        recipes: None,
        gather: None,
        members: snapshot.world().is_some_and(|w| w.value.members),
        allow_wilderness: effective_allow_wilderness(args.walk, cx),
        wilderness: cx.wilderness(),
        stats: snapshot.stats().map_or(&[][..], |rows| rows.value),
        quests: Some(&quests),
        protected_slots: 0,
    };
    let stock = snapshot.stock();
    let verdict = plan::plan(&request, &stock, world).map_err(|err| err.to_string())?;
    Ok((id, request, verdict))
}

/// Evaluate a dry-run (`api.can_acquire`) against live `Stock`, stats, quests, and wilderness rules.
pub fn evaluate_seat_plan<'a>(
    args: &AcquireSeatArgs,
    selected: &Arc<SelectedGameData>,
    cx: &ActionContext<'a>,
) -> (
    Result<(i32, AcquireRequest, AcquireVerdict), String>,
    SnapshotView<'a>,
) {
    let snapshot = cx.snapshot();
    let res = plan_seat_inner(args, selected, cx, &snapshot);
    (res, snapshot)
}

/// Convert an [`AcquireVerdict`] into a dry-run [`AcquireSeatReceipt`].
pub fn dry_run_receipt(
    item_id: i32,
    verdict: AcquireVerdict,
    stock: &api::stock::Stock<'_>,
) -> AcquireSeatReceipt {
    let held = stock.held(item_id).unwrap_or(0);
    match verdict {
        AcquireVerdict::Satisfied => AcquireSeatReceipt::satisfied(held),
        AcquireVerdict::Plan(plan)
            if plan.scan
                && plan.dag.is_none()
                && plan.withdrawal_count == 0
                && plan.purchase_count == 0 =>
        {
            AcquireSeatReceipt {
                ok: true,
                complete: false,
                status: "needs_bank_scan".to_owned(),
                held,
                bought: 0,
                deposited: 0,
                steps: 0,
                coins: 0,
                trips: 0,
                reason: None,
            }
        }
        AcquireVerdict::Plan(plan) => {
            let (steps, coins, trips) = match plan.dag.as_ref() {
                Some(planned) => (
                    u32::try_from(planned.plan.steps.len()).unwrap_or(u32::MAX),
                    planned.plan.coin_reserve,
                    planned.plan.trips,
                ),
                None => (
                    u32::try_from(plan.withdrawal_count + plan.purchase_count).unwrap_or(u32::MAX),
                    0,
                    1,
                ),
            };
            AcquireSeatReceipt {
                ok: true,
                complete: false,
                status: "plan".to_owned(),
                held,
                bought: 0,
                deposited: 0,
                steps,
                coins,
                trips,
                reason: None,
            }
        }
        AcquireVerdict::Blocked(block) => AcquireSeatReceipt {
            ok: false,
            complete: false,
            status: "blocked".to_owned(),
            held,
            bought: 0,
            deposited: 0,
            steps: 0,
            coins: 0,
            trips: 0,
            reason: Some(format!("{}: {}", block.code(), block.message)),
        },
    }
}
