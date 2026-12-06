//! Merge this tick's machine ops into the interact batch.

use crate::shim::MaybeInteractReq;
use script::interact::InteractReq;

use super::host::{PlacedOp, HOST};
use super::seat_start::CapturedLineage;

/// Merge this tick's machine ops into the drained JS rows in emit order.
pub(crate) fn merge_ops(rows: Vec<MaybeInteractReq>) -> Vec<InteractReq> {
    let ops = sorted_ops();
    let mut out = Vec::with_capacity(rows.len() + ops.len());
    let mut ops = ops.into_iter().peekable();
    for (index, row) in rows.into_iter().enumerate() {
        while ops.peek().is_some_and(|op| op.at <= index) {
            out.push(ops.next().expect("peeked placed op").request);
        }
        if let MaybeInteractReq::Req(request) = row {
            out.push(request);
        }
    }
    out.extend(ops.map(|op| op.request));
    mark_releases_encoded(out.iter());
    out
}

pub(super) fn survives_revocation(request: &InteractReq, lineage: CapturedLineage) -> bool {
    !lineage.dropped || !request.is_game() || matches!(request, InteractReq::AbortWalk { .. })
}

pub(crate) fn merge_ops_with_lineage(
    rows: Vec<MaybeInteractReq>,
    lineages: Vec<CapturedLineage>,
) -> Result<Vec<(InteractReq, CapturedLineage)>, String> {
    if rows.len() != lineages.len() {
        return Err(format!(
            "interact lineage count {} does not match row count {}",
            lineages.len(),
            rows.len()
        ));
    }
    let ops = sorted_ops();
    let mut out = Vec::with_capacity(rows.len() + ops.len());
    let mut ops = ops.into_iter().peekable();
    for (index, (row, lineage)) in rows.into_iter().zip(lineages).enumerate() {
        while ops.peek().is_some_and(|op| op.at <= index) {
            let op = ops.next().expect("peeked placed op");
            if survives_revocation(&op.request, op.lineage) {
                out.push((op.request, op.lineage));
            }
        }
        if let MaybeInteractReq::Req(request) = row {
            if survives_revocation(&request, lineage) {
                out.push((request, lineage));
            }
        }
    }
    out.extend(
        ops.filter(|op| survives_revocation(&op.request, op.lineage))
            .map(|op| (op.request, op.lineage)),
    );
    mark_releases_encoded(out.iter().map(|(request, _)| request));
    Ok(out)
}

/// A held tick drops its public actions; machine ops go with them.
pub(crate) fn drop_ops() {
    HOST.with(|host| host.borrow_mut().ops.clear());
}

/// This tick's placed machine ops, taken from the host in row order.
fn sorted_ops() -> Vec<PlacedOp> {
    let mut ops = HOST.with(|host| std::mem::take(&mut host.borrow_mut().ops));
    ops.sort_by_key(|op| op.at);
    ops
}

/// Record every walk release in `requests` as encoded, so the host stops carrying it.
fn mark_releases_encoded<'a>(requests: impl Iterator<Item = &'a InteractReq>) {
    HOST.with(|host| {
        let mut host = host.borrow_mut();
        for request in requests {
            if let InteractReq::AbortWalk { request_id } = request {
                host.mark_walk_release_encoded(*request_id);
            }
        }
    });
}
