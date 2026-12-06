use super::*;
/// Select and acknowledge the native aggressive melee style after wielding.
pub(crate) fn is_aggressive_combat_style(label: &str) -> bool {
    label.to_ascii_lowercase().contains("aggressive")
}

/// The aggressive Strength-style widget's component id: the first available
/// side tab's root, the aggressive mode-1 style label among its widgets, and
/// that style's component. A named helper: the press closure below holds no
/// nested predicate closure, so closure depth stays at one.
fn aggressive_strength_style_component(snapshot: &GameSnapshot) -> Option<i32> {
    let root = snapshot
        .side_tabs()
        .iter()
        .find(|tab| tab.index == 0 && tab.available)
        .map(|tab| tab.root_component_id)?;
    let style = api::query::widget_search::combat_style_labels(snapshot, root, 43)
        .into_iter()
        .find(|style| style.mode == 1 && is_aggressive_combat_style(&style.label))?;
    Some(style.component_id)
}

pub(crate) fn select_strength_combat_style_step() -> Step {
    Step {
        name: "select and acknowledge native Strength combat style before Start",
        kind: StepKind::Perform {
            send: Box::new(|c, snapshot| {
                let Some(component_id) = aggressive_strength_style_component(snapshot) else {
                    return false;
                };
                let ctx = ReadContext::new(snapshot);
                let Some(widget) = ctx.component(component_id) else {
                    return false;
                };
                matches!(
                    Interactions::new(snapshot, c).press(widget),
                    SendResult::Sent { .. }
                )
            }),
        },
        wait: Wait {
            arm: Proof::VarpExact { id: 43, value: 1 },
            budget_ticks: 200,
        },
    }
}
