//! Requirement gates carried by a proven trajectory: what the handler reads,
//! and the minimum observed level each requirement keeps.
use super::*;

#[derive(PartialEq, Eq)]
pub enum End {
    Continue,
    Return,
    Refused,
}

pub(super) fn has_requirement(needs: &Needs) -> bool {
    needs.members
        || !needs.quests.is_empty()
        || !needs.forbidden_held.is_empty()
        || !needs.forbidden_worn.is_empty()
        || needs
            .skills
            .iter()
            .chain(&needs.items)
            .chain(&needs.worn)
            .chain(&needs.varps)
            .any(|(_, minimum)| *minimum > 0)
}

pub(super) fn tool_needs(tool: Tool) -> Needs {
    let mut needs = Needs {
        skills: vec![(tool.skill, tool.level)],
        ..Needs::default()
    };
    if tool.worn {
        needs.worn.push((tool.obj, 1));
    } else {
        needs.items.push((tool.obj, 1));
    }
    needs
}
