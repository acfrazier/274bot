//! Queue-row eligibility from quest-tab, skill, varp and world evidence.
use super::compile::{CompiledEligibility, CompiledPath, CompiledRequirement};
use api::quest_facts::QuestCatalog;
use api::selected::{QuestGate, RequirementKind, SkillMinimum};
use api::snapshot::{QuestListStatus, SnapshotView, StatView};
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
/// requirements.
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
        QuestListStatus::NotStarted
    } else {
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

    check_requirements(header, view, quests, &mut skills, &mut reasons);

    if reasons.is_empty() {
        EligibilityResult {
            state: Eligibility::Ready,
            skill_gates: skills,
        }
    } else {
        blocked(reasons, skills)
    }
}

/// Checks the header's skill, quest, quest-point and membership requirements
/// that gate the path's start. Item requirements are not checked here: the step
/// that needs an item withdraws, buys or gathers it and stops at that step with
/// the exact shortage, so a bank-memory snapshot never refuses a quest.
fn check_requirements(
    header: &CompiledEligibility,
    view: &SnapshotView<'_>,
    quests: &QuestCatalog,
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
