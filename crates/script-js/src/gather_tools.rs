//! Posted gather-tool rows for the `content` payload, from selected item aliases.

use api::game_data::SelectedGameData;
use api::gather_tools::{GatherTool, AXES, PICKAXES};

fn tool_rows(data: Option<&SelectedGameData>, rows: &[GatherTool]) -> Vec<serde_json::Value> {
    let Some(data) = data else {
        return Vec::new();
    };
    rows.iter()
        .copied()
        .filter_map(|tool| {
            let id = data.item_by_alias(tool.alias)?.id;
            Some(serde_json::json!({
                "id": id,
                "name": tool.name,
                "use_skill": tool.use_skill,
                "use_level": tool.use_level,
                "wield_attack": tool.wield_attack,
            }))
        })
        .collect()
}

/// Posted onto `__rs2b0t_host.content.gather_tools` from selected item aliases.
pub(crate) fn content_json_value(data: Option<&SelectedGameData>) -> serde_json::Value {
    serde_json::json!({
        "axes": tool_rows(data, AXES),
        "pickaxes": tool_rows(data, PICKAXES),
    })
}
