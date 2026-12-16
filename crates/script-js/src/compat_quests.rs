//! Quest records exposed to JS/catalog scripts, built from selected content and Quester v2 docs.

use api::game_data::{QuestIdentityRow, SelectedGameData};
use script::quester_v2::registry::bundled_quest;
use script::quester_v2::schema::QuestDoc;

/// Content ids that rs2b0t names differently (`AccountLeveler/dragons.ts:8`).
const RS2B0T_IDS: [(&str, &str); 1] = [("fortress", "blackknight")];

/// One quest record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompatQuest {
    pub id: String,
    pub name: String,
    pub quest_points: i32,
    /// `None` when no bundled quest states this quest's requirements.
    pub requirements: Option<CompatRequirements>,
}

/// The start requirements of one quest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompatRequirements {
    pub min_quest_points: Option<u16>,
    /// `(skill, level)` in lowercase.
    pub skills: Vec<(String, u16)>,
    /// Display names of the quests that must be finished first.
    pub quests: Vec<String>,
}

/// Every quest of the selected content, or `None` without quest identity.
pub fn compat_quests(selected: &SelectedGameData) -> Option<Vec<CompatQuest>> {
    let identity = selected.quest_identity()?;
    Some(
        identity
            .rows
            .iter()
            .filter(|row| row.kind == "quest")
            .map(|row| compat_quest(&identity.rows, row))
            .collect(),
    )
}

fn compat_quest(rows: &[QuestIdentityRow], row: &QuestIdentityRow) -> CompatQuest {
    let requirements = bundled_quest(&row.id).map(|doc| requirements_from_doc(&doc, rows));
    CompatQuest {
        id: rs2b0t_id(row.id.as_str()).to_owned(),
        name: row.display.clone(),
        quest_points: row.quest_points,
        requirements,
    }
}

fn requirements_from_doc(doc: &QuestDoc, rows: &[QuestIdentityRow]) -> CompatRequirements {
    let min_quest_points = (doc.min_qp > 0)
        .then(|| u16::try_from(doc.min_qp).ok())
        .flatten();
    let skills = doc
        .skills
        .iter()
        .filter_map(|req| {
            let lvl = u16::try_from(req.level).ok()?;
            Some((req.skill.to_ascii_lowercase(), lvl))
        })
        .collect();
    let quests = doc
        .prereqs
        .iter()
        .filter_map(|id| display_name(rows, id))
        .collect();
    CompatRequirements {
        min_quest_points,
        skills,
        quests,
    }
}

fn display_name(rows: &[QuestIdentityRow], id: &str) -> Option<String> {
    rows.iter()
        .find(|row| row.id == id)
        .map(|row| row.display.clone())
}

fn rs2b0t_id(content_id: &str) -> &str {
    RS2B0T_IDS
        .iter()
        .find_map(|(content, compat)| (*content == content_id).then_some(*compat))
        .unwrap_or(content_id)
}
