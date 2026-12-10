//! Shared gather-tool readiness and candidate selection across provisioning and execution.

use crate::gatherer::supply;
use crate::native_bank::BankItem;
use api::gather_methods::{GatherCatalog, GatherMethod};
use api::selected::Truth;
use api::snapshot::{SnapshotView, StatView};
use api::stock::Stock;
use std::sync::Arc;

/// Outcome of evaluating a compiled gather step's methods against snapshot and bank stock.
pub(in crate::quester) enum GatherToolSelection<'a> {
    Ready,
    Unobserved,
    NeedTool {
        banked: Option<&'a BankItem>,
        first_legal: Option<&'a BankItem>,
    },
    Refused(Arc<str>),
}

#[derive(Default)]
struct ToolPicks<'a> {
    first_legal: Option<&'a BankItem>,
    banked: Option<&'a BankItem>,
}

/// Evaluates compiled gather methods against the snapshot and bank stock without matching on
/// raw refusal text. Any ready method wins; otherwise missing-tool candidates are gathered
/// across all stat-legal methods.
pub(in crate::quester) fn select_gather_tool<'a>(
    snapshot: SnapshotView<'_>,
    stock: &Stock<'_>,
    catalog: &GatherCatalog,
    methods: &[usize],
    tools: &'a [BankItem],
) -> GatherToolSelection<'a> {
    let Some(stats) = snapshot.stats().map(|stats| stats.value) else {
        return GatherToolSelection::Unobserved;
    };
    let mut unobserved = false;
    let mut missing_tool = false;
    let mut refusal = None;
    let mut picks = ToolPicks::default();
    for &index in methods {
        let Some(method) = catalog.methods().get(index) else {
            continue;
        };
        match supply::method_readiness(snapshot, method, true) {
            supply::MethodReadiness::Ready => return GatherToolSelection::Ready,
            supply::MethodReadiness::Unobserved => unobserved = true,
            supply::MethodReadiness::MissingTool => {
                missing_tool = true;
                pick_method_tool(method, stats, stock, tools, &mut picks);
            }
            supply::MethodReadiness::Refused(reason) => {
                refusal.get_or_insert(reason);
            }
        }
    }
    if unobserved {
        GatherToolSelection::Unobserved
    } else if missing_tool {
        GatherToolSelection::NeedTool {
            banked: picks.banked,
            first_legal: picks.first_legal,
        }
    } else {
        GatherToolSelection::Refused(refusal.expect("compiled gather methods are nonempty"))
    }
}

fn pick_method_tool<'a>(
    method: &GatherMethod,
    stats: &[StatView],
    stock: &Stock<'_>,
    tools: &'a [BankItem],
    picks: &mut ToolPicks<'a>,
) {
    if picks.banked.is_some() {
        return;
    }
    for candidate in supply::method_tool_candidates(method, stats) {
        let Some(item) = tools.iter().find(|tool| tool.id == candidate.item) else {
            continue;
        };
        picks.first_legal.get_or_insert(item);
        if stock.bank_has(candidate.item, 1) == Truth::True {
            picks.banked = Some(item);
            break;
        }
    }
}
