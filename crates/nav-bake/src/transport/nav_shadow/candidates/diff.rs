//! Diffs of a stage run's projected edges against the baseline bake edges.

use nav_planner::transport::TransportKind;

use super::*;

impl NavShadow {
    /// Compare the stage-owned projected edges with the baseline edges of the same entry.
    pub(super) fn compare_stand_edges(
        &mut self,
        candidate: CandidateEntry<'_>,
        placed_id: PlacedId,
        candidates: &[(usize, TransportEdge)],
        results: &[CandidateSummary],
        handler_source: &str,
    ) {
        let mut relevant = baseline_relevant(candidate);
        let mut diffs = matched_diffs(
            candidate,
            placed_id,
            candidates,
            results,
            &mut relevant,
            handler_source,
        );
        diffs.extend(removed_diffs(
            candidate,
            placed_id,
            relevant,
            results,
            handler_source,
        ));
        self.report.diffs.extend(diffs);
    }
}

/// Baseline edges of this entry's own option-one crossing that a stage run may replace.
fn baseline_relevant(candidate: CandidateEntry<'_>) -> Vec<&TransportEdge> {
    candidate
        .baseline
        .iter()
        .filter(|edge| {
            edge.loc_id == candidate.loc_type
                && edge.option == 1
                && edge.takeoff.is_none()
                && edge.dir == candidate.direction
                && matches!(edge.kind, TransportKind::Door | TransportKind::Ladder)
        })
        .collect()
}

/// Diffs for each projected edge, matched against and consuming its baseline edge.
fn matched_diffs(
    candidate: CandidateEntry<'_>,
    placed_id: PlacedId,
    candidates: &[(usize, TransportEdge)],
    results: &[CandidateSummary],
    relevant: &mut Vec<&TransportEdge>,
    handler_source: &str,
) -> Vec<EdgeDiff> {
    let mut diffs = Vec::with_capacity(candidates.len());
    for (path, edge) in candidates {
        let row = results.iter().find(|row| row.path == *path);
        let candidate_summary = edge_summary(edge);
        let baseline_edge = relevant
            .iter()
            .position(|baseline| edge_identity_eq(baseline, edge))
            .map(|index| relevant.remove(index));
        let baseline_summary = baseline_edge.map(edge_summary);
        let status = match baseline_summary.as_ref() {
            Some(summary) if summary == &candidate_summary => "unchanged",
            Some(_) => "changed",
            None => "added",
        };
        diffs.push(EdgeDiff {
            status: status.to_owned(),
            changed_fields: baseline_summary.as_ref().map_or_else(Vec::new, |summary| {
                edge_changed_fields(summary, &candidate_summary)
            }),
            baseline: baseline_summary,
            candidate: Some(candidate_summary),
            loc_type: candidate.loc_type,
            placed_id: placed_id.0,
            stand: candidate.stand.map(tile_summary),
            handler_source: Some(handler_source.to_owned()),
            last_move: row.and_then(|row| row.last_move.clone()),
            blocked_by: row.map_or_else(Vec::new, |row| row.blocked_by.clone()),
            world_reads_after_suspend: row.map_or(0, |row| row.world_reads_after_suspend),
            members_allocation: row.is_some_and(|row| row.members_allocation),
            members_sources: row.map_or_else(Vec::new, |row| row.members_sources.clone()),
        });
    }
    diffs
}

/// Diffs for baseline edges that no projected edge replaced.
fn removed_diffs(
    candidate: CandidateEntry<'_>,
    placed_id: PlacedId,
    relevant: Vec<&TransportEdge>,
    results: &[CandidateSummary],
    handler_source: &str,
) -> Vec<EdgeDiff> {
    let blocked_by = unique_rivals(results);
    let world_reads_after_suspend = results
        .iter()
        .map(|row| row.world_reads_after_suspend)
        .max()
        .unwrap_or(0);
    let last_move = results
        .iter()
        .find(|row| !row.blocked_by.is_empty())
        .and_then(|row| row.last_move.clone());
    relevant
        .into_iter()
        .map(|edge| EdgeDiff {
            status: "removed".to_owned(),
            baseline: Some(edge_summary(edge)),
            candidate: None,
            changed_fields: Vec::new(),
            loc_type: candidate.loc_type,
            placed_id: placed_id.0,
            stand: candidate.stand.map(tile_summary),
            handler_source: Some(handler_source.to_owned()),
            last_move: last_move.clone(),
            blocked_by: blocked_by.clone(),
            world_reads_after_suspend,
            members_allocation: false,
            members_sources: Vec::new(),
        })
        .collect()
}

/// The rivals blocking any row, each path once, in first-seen order.
fn unique_rivals(results: &[CandidateSummary]) -> Vec<RivalSummary> {
    let mut blocked_by: Vec<RivalSummary> = Vec::new();
    for rival in results.iter().flat_map(|row| row.blocked_by.iter()) {
        if !blocked_by.iter().any(|seen| seen.path == rival.path) {
            blocked_by.push(rival.clone());
        }
    }
    blocked_by
}
