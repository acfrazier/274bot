//! POI record construction: the label file scan, record assembly and
//! validation, and the small entity/coverage helpers the emitters share.

use std::path::Path;

use client::config::{LocType, NpcType};
use nav_planner::map::formats::{CoverageIssue, CoverageLevel, CoverageReason};
use nav_planner::map::poi::{
    Capability, CapabilityEvidence, DisplayAnchor, EntityKind, Footprint, PoiKey, PoiKind,
    PoiRecord, SourceSpace,
};
use nav_planner::map::{Rows, Text};

use super::bank::HandlerService;

pub(super) fn emit_label_records(
    content_root: &Path,
    records: &mut Vec<PoiRecord>,
    unresolved: &mut Vec<(CoverageReason, String, u32)>,
) -> Result<CoverageLevel, String> {
    let path = content_root.join("maps/labels.txt");
    let Ok(bytes) = std::fs::read(&path) else {
        push_issue(
            unresolved,
            CoverageReason::MissingLabels,
            "maps/labels.txt",
            1,
        );
        return Ok(CoverageLevel::Unavailable);
    };
    let text_body = String::from_utf8_lossy(&bytes);
    let mut count = 0u32;
    for (index, raw) in text_body.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(row) = parse_label_line(line) else {
            push_issue(
                unresolved,
                CoverageReason::MissingLabels,
                &format!("maps/labels.txt:{}", index + 1),
                1,
            );
            continue;
        };
        count += 1;
        records.push(poi_record(
            PoiKey {
                entity: EntityKind::Label,
                id: (index as u32).saturating_add(1),
                x: row.x,
                z: row.z,
                source: SourceSpace::ServerGame { plane: 0 },
                shape: 0,
                rotation: 0,
            },
            &row.name,
            PoiKind::Label {
                priority: row.priority,
            },
            Footprint {
                width: 1,
                length: 1,
            },
            vec![(
                PoiKind::Label {
                    priority: row.priority,
                },
                CapabilityEvidence::SourceLabel {
                    reference: text("maps/labels.txt")?,
                },
            )],
        )?);
    }
    Ok(if count == 0 {
        CoverageLevel::Limited
    } else {
        CoverageLevel::Complete
    })
}

struct LabelRow {
    name: String,
    x: i32,
    z: i32,
    priority: u8,
}

fn parse_label_line(line: &str) -> Option<LabelRow> {
    let line = line.strip_prefix('=')?;
    let mut parts = line.rsplitn(4, ',');
    let priority = parts.next()?.trim();
    let z = parts.next()?.trim();
    let x = parts.next()?.trim();
    let name = parts.next()?.trim();
    Some(LabelRow {
        name: name.to_string(),
        x: x.parse().ok()?,
        z: z.parse().ok()?,
        priority: priority.parse().ok()?,
    })
}

pub(super) fn poi_record(
    key: PoiKey,
    name: &str,
    kind: PoiKind,
    footprint: Footprint,
    evidence: Vec<(PoiKind, CapabilityEvidence)>,
) -> Result<PoiRecord, String> {
    let plane = key
        .source
        .game_plane()
        .map_err(|e| format!("navpois plane: {e}"))?
        .ok_or_else(|| "navpois placement dropped by LINK_BELOW".to_string())?;
    let evidence = Rows::new(
        evidence
            .into_iter()
            .map(|(_, evidence)| evidence)
            .take(8)
            .collect(),
    )
    .map_err(|e| format!("navpois evidence: {e}"))?;
    let record = PoiRecord {
        key,
        name: text(name)?,
        kind,
        effective_plane: plane,
        footprint,
        display: DisplayAnchor {
            x: f64::from(key.x) + 0.5,
            z: f64::from(key.z) + 0.5,
            plane,
        },
        evidence,
        walk_target: None,
    };
    record
        .validate()
        .map_err(|e| format!("navpois record: {e}"))?;
    Ok(record)
}

pub(super) fn source_service(service: &HandlerService) -> CapabilityEvidence {
    CapabilityEvidence::SourceService {
        capability: Capability::Bank,
        trigger: service.trigger,
        eligibility: service.eligibility,
        reference: Text::new(&service.reference)
            .unwrap_or_else(|_| Text::new("rs2").expect("Static service reference is valid")),
    }
}

pub(super) fn text(value: &str) -> Result<Text, String> {
    let value = if value.is_empty() { "unknown" } else { value };
    let value = if value.len() > Text::MAX_BYTES {
        &value[..Text::MAX_BYTES]
    } else {
        value
    };
    Text::new(value).map_err(|e| format!("navpois text: {e}"))
}

pub(super) fn kind_rank(kind: PoiKind) -> u8 {
    match kind {
        PoiKind::Bank => 0,
        PoiKind::Shop => 1,
        PoiKind::Altar => 2,
        PoiKind::Label { .. } => 3,
        PoiKind::MapSymbol { .. } => 4,
        PoiKind::Transport => 5,
        PoiKind::Teleport => 6,
    }
}

pub(super) fn evidence_eq(a: &CapabilityEvidence, b: &CapabilityEvidence) -> bool {
    a == b
}

pub(super) fn mapfunction(loc: &LocType) -> Option<u16> {
    (loc.mapfunction >= 0).then_some(loc.mapfunction as u16)
}

pub(super) fn entity_npc(npcs: &[NpcType], id: i32) -> Option<&NpcType> {
    if let Some(npc) = npcs.get(id as usize).filter(|npc| npc.id == id) {
        return Some(npc);
    }
    npcs.iter().find(|npc| npc.id == id)
}

pub(super) fn entity_loc(locs: &[LocType], id: i32) -> Option<&LocType> {
    if let Some(loc) = locs.get(id as usize).filter(|loc| loc.id == id) {
        return Some(loc);
    }
    locs.iter().find(|loc| loc.id == id)
}

pub(super) fn push_issue(
    issues: &mut Vec<(CoverageReason, String, u32)>,
    reason: CoverageReason,
    reference: &str,
    count: u32,
) {
    if let Some(row) = issues
        .iter_mut()
        .find(|(existing, path, _)| *existing == reason && path == reference)
    {
        row.2 += count;
        return;
    }
    issues.push((reason, reference.to_string(), count));
}

pub(super) fn unresolved_rows(
    mut issues: Vec<(CoverageReason, String, u32)>,
) -> Vec<CoverageIssue> {
    issues.sort_by(|a, b| a.1.cmp(&b.1));
    if issues.len() > 128 {
        let extra = issues.len() as u32 - 127;
        issues.truncate(127);
        issues.push((
            CoverageReason::UnresolvedHandler,
            format!("{extra} additional unresolved handlers"),
            extra,
        ));
    }
    issues
        .into_iter()
        .filter_map(|(reason, reference, count)| {
            Some(CoverageIssue {
                reason,
                reference: Text::new(&reference).ok()?,
                count,
            })
        })
        .collect()
}
