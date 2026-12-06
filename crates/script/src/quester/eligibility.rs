//! Queue-row eligibility from quest-tab, skill, varp, world and bank evidence.
use super::compile::{CompiledEligibility, CompiledItemKind, CompiledPath, CompiledRequirement};
use api::bank_memory::Origin;
use api::quest_facts::QuestCatalog;
use api::selected::{QuestGate, RequirementKind, SkillMinimum};
use api::snapshot::{QuestListStatus, SnapshotView, StatView};
use api::stock::Stock;
use std::sync::Arc;

const QUEST_POINTS_VARP: i32 = 101;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockReason {
    pub id: Arc<str>,
    pub detail: Arc<str>,
    pub source: Option<Arc<str>>,
}

impl std::fmt::Display for BlockReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.id, self.detail)?;
        if let Some(source) = self.source.as_deref().filter(|source| !source.is_empty()) {
            write!(f, " (source: {source})")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Eligibility {
    Ready,
    Done,
    Blocked(Vec<BlockReason>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillGate {
    pub id: Arc<str>,
    pub skill: u8,
    pub name: Arc<str>,
    pub required: u16,
    pub live: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EligibilityResult {
    pub state: Eligibility,
    pub skill_gates: Vec<SkillGate>,
}

/// Evaluate one compiled queue row. A completed quest is terminal before any
/// requirements; item requirements apply only before the quest starts and
/// read the frame's `Stock` (pack, worn and the account's bank memory).
pub fn evaluate(
    path: &CompiledPath,
    view: &SnapshotView<'_>,
    quests: &QuestCatalog,
) -> EligibilityResult {
    evaluate_path(path, &path.eligibility, view, quests)
}

fn evaluate_path(
    path: &CompiledPath,
    header: &CompiledEligibility,
    view: &SnapshotView<'_>,
    quests: &QuestCatalog,
) -> EligibilityResult {
    let mut skills = Vec::new();
    let status = if path.kind == super::path::PathKind::Miniquest {
        // Completion is proved by the owned card/guard reader, not a fabricated tab row.
        QuestListStatus::NotStarted
    } else {
        // `display_name` is UI-only; this joins the selected quest identity to the tab row.
        let Some(status) = super::progress::quest_colour(path, quests, *view) else {
            return blocked(
                vec![reason(
                    "quest-status",
                    "quest-tab status is not observed",
                    None,
                )],
                skills,
            );
        };
        status
    };
    if status == QuestListStatus::Complete {
        return EligibilityResult {
            state: Eligibility::Done,
            skill_gates: skills,
        };
    }
    if status == QuestListStatus::Unknown {
        return blocked(
            vec![reason(
                "quest-status",
                "quest-tab row has an unknown colour",
                None,
            )],
            skills,
        );
    }

    let started = status == QuestListStatus::InProgress;
    let mut reasons = Vec::new();
    if header.members {
        check_membership(
            view,
            "members",
            "quest requires a members world",
            None,
            &mut reasons,
        );
    }

    check_requirements(header, view, quests, started, &mut skills, &mut reasons);

    if !started {
        check_must_have_items(header, view, &mut reasons);
    }

    if reasons.is_empty() {
        EligibilityResult {
            state: Eligibility::Ready,
            skill_gates: skills,
        }
    } else {
        blocked(reasons, skills)
    }
}

/// Checks the header's requirements that gate the path's start. Item requirements
/// apply only before the quest is started.
fn check_requirements(
    header: &CompiledEligibility,
    view: &SnapshotView<'_>,
    quests: &QuestCatalog,
    started: bool,
    skills: &mut Vec<SkillGate>,
    reasons: &mut Vec<BlockReason>,
) {
    let stats = view.stats().map(|observed| observed.value);
    for requirement in header.requirements.iter() {
        if !requirement.at_start {
            continue;
        }
        match &requirement.kind {
            RequirementKind::Skill(minimum) => {
                check_skill(requirement, *minimum, stats, skills, reasons);
            }
            RequirementKind::Item(item) if !started => {
                check_item(requirement, item.item, item.count, &view.stock(), reasons);
            }
            RequirementKind::Item(_) => {}
            RequirementKind::Quest(gate) => {
                let id = match gate {
                    QuestGate::Complete(id) => id.0.as_ref(),
                    QuestGate::Window(window) | QuestGate::WindowOrComplete(window) => {
                        window.quest.0.as_ref()
                    }
                };
                check_quest(requirement, id, view, quests, reasons);
            }
            RequirementKind::QuestPoints(required) => {
                check_quest_points(requirement, *required, view, reasons);
            }
            RequirementKind::MembersWorld => check_membership(
                view,
                requirement.id.0.as_ref(),
                "a members world is required",
                Some(requirement.source.as_ref()),
                reasons,
            ),
        }
    }
}

/// Checks the must-have items the header names before the quest starts.
fn check_must_have_items(
    header: &CompiledEligibility,
    view: &SnapshotView<'_>,
    reasons: &mut Vec<BlockReason>,
) {
    let stock = view.stock();
    for item in header
        .items
        .iter()
        .filter(|item| item.kind == CompiledItemKind::MustHave)
    {
        check_item(
            &CompiledRequirement {
                id: api::selected::FactKey::new(&item.name),
                at_start: true,
                source: Arc::from(""),
                kind: RequirementKind::MembersWorld,
            },
            item.id,
            item.qty,
            &stock,
            reasons,
        );
    }
}

fn tab_status(view: &SnapshotView<'_>, display: &str) -> Option<QuestListStatus> {
    view.quest_statuses()?
        .value
        .iter()
        .find(|row| row.name.trim().eq_ignore_ascii_case(display.trim()))
        .map(|row| row.status())
}

fn check_skill(
    requirement: &CompiledRequirement,
    minimum: SkillMinimum,
    stats: Option<&[StatView]>,
    skill_gates: &mut Vec<SkillGate>,
    reasons: &mut Vec<BlockReason>,
) {
    let live = stats.and_then(|stats| find_live_skill(stats, i32::from(minimum.skill)));
    let name = live
        .map(|stat| Arc::from(stat.name.as_str()))
        .unwrap_or_else(|| Arc::from(format!("skill {}", minimum.skill)));
    skill_gates.push(SkillGate {
        id: Arc::clone(&requirement.id.0),
        skill: minimum.skill,
        name,
        required: minimum.level,
        live: live.map(|stat| stat.base),
    });
    match live {
        Some(stat) if stat.base >= i32::from(minimum.level) => {}
        Some(stat) => reasons.push(requirement_reason(
            requirement,
            &format!(
                "{} requires level {}, live base level is {}",
                stat.name, minimum.level, stat.base
            ),
        )),
        None => reasons.push(requirement_reason(
            requirement,
            &format!(
                "skill {} level is not observed (requires {})",
                minimum.skill, minimum.level
            ),
        )),
    }
}

/// The live row of skill `index` when the skill is in use.
fn find_live_skill(stats: &[StatView], index: i32) -> Option<&StatView> {
    stats.iter().find(|stat| stat.index == index && stat.used)
}

/// A `mustHave` row blocks only on a shortage the account's bank memory
/// observed this session (design-bank-snapshot §2.4): an `Unknown` or
/// `Hint` bank fails open and the provisioner's verifying scan decides.
/// Worn items count (a quest item you wear is carried).
fn check_item(
    requirement: &CompiledRequirement,
    item_id: i32,
    required: u32,
    stock: &Stock<'_>,
    reasons: &mut Vec<BlockReason>,
) {
    if stock.banked_origin() != Origin::Session {
        return;
    }
    let banked = u64::try_from(stock.banked(item_id).unwrap_or(0).max(0)).unwrap_or(0);
    let required = u64::from(required);
    if banked >= required {
        return;
    }
    let Some(held) = stock.held(item_id) else {
        reasons.push(requirement_reason(
            requirement,
            "inventory is not observed while checking this required item",
        ));
        return;
    };
    let worn = u64::try_from(stock.worn(item_id).unwrap_or(0).max(0)).unwrap_or(0);
    let total = u64::try_from(held.max(0))
        .unwrap_or(0)
        .saturating_add(worn)
        .saturating_add(banked);
    if total < required {
        reasons.push(requirement_reason(
            requirement,
            &format!(
                "item {} requires {required}, only {total} is carried or in the bank seen this session",
                requirement.id.0
            ),
        ));
    }
}

fn check_quest(
    requirement: &CompiledRequirement,
    quest_id: &str,
    view: &SnapshotView<'_>,
    quests: &QuestCatalog,
    reasons: &mut Vec<BlockReason>,
) {
    let Some(facts) = quests.quest(quest_id).ok() else {
        reasons.push(requirement_reason(
            requirement,
            &format!("required quest {quest_id} is not in the selected quest catalog"),
        ));
        return;
    };
    match tab_status(view, &facts.display) {
        Some(QuestListStatus::Complete) => {}
        Some(status) => reasons.push(requirement_reason(
            requirement,
            &format!("quest {quest_id} is {}, not complete", status.as_str()),
        )),
        None => reasons.push(requirement_reason(
            requirement,
            &format!("quest {quest_id} status is not observed"),
        )),
    }
}

fn check_quest_points(
    requirement: &CompiledRequirement,
    required: u16,
    view: &SnapshotView<'_>,
    reasons: &mut Vec<BlockReason>,
) {
    let value = view.varps().and_then(|observed| {
        for varp in observed.value.iter() {
            if varp.index == QUEST_POINTS_VARP {
                return Some(varp.value);
            }
        }
        None
    });
    match value {
        Some(live) if live >= i32::from(required) => {}
        Some(live) => reasons.push(requirement_reason(
            requirement,
            &format!("requires {required} quest points, live total is {live}"),
        )),
        None => reasons.push(requirement_reason(
            requirement,
            "quest-point varp 101 is not observed",
        )),
    }
}

fn check_membership(
    view: &SnapshotView<'_>,
    id: &str,
    detail: &str,
    source: Option<&str>,
    reasons: &mut Vec<BlockReason>,
) {
    match view.world().map(|observed| observed.value.members) {
        Some(true) => {}
        Some(false) => reasons.push(reason(id, detail, source)),
        None => reasons.push(reason(id, "world membership is not observed", source)),
    }
}

fn requirement_reason(requirement: &CompiledRequirement, detail: &str) -> BlockReason {
    reason(
        requirement.id.0.as_ref(),
        detail,
        Some(requirement.source.as_ref()),
    )
}

fn reason(id: &str, detail: &str, source: Option<&str>) -> BlockReason {
    BlockReason {
        id: Arc::from(id),
        detail: Arc::from(detail),
        source: source.map(Arc::from),
    }
}

fn blocked(reasons: Vec<BlockReason>, skill_gates: Vec<SkillGate>) -> EligibilityResult {
    EligibilityResult {
        state: Eligibility::Blocked(reasons),
        skill_gates,
    }
}
