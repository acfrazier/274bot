use std::sync::Arc;

use api::game_data::SelectedGameData;
use host_play::tick_engine_test_support::TickEngineTrace;

pub fn native_click_within(trace: &TickEngineTrace, origin: u32, budget: u32) -> bool {
    trace.wire.iter().any(|packet| {
        packet.request_id.is_none()
            && packet.game_tick.wrapping_sub(origin) <= budget
            && [
                client::io::ClientProt289::OPLOC1.id as u8,
                client::io::ClientProt289::OPNPC1.id as u8,
            ]
            .contains(&packet.opcode)
    })
}

pub fn first_arm_budget(
    selected: Arc<SelectedGameData>,
    method_id: &str,
    tool: i32,
    start_edges: u32,
) -> Result<u32, String> {
    let catalog =
        api::selected::FamilyPreparation::run(move |worker| selected.prepare_gathering(worker))
            .map_err(|error| format!("start gathering preparation: {error:?}"))?
            .join()
            .map_err(|error| format!("join gathering preparation: {error:?}"))?
            .map_err(|error| format!("prepare gathering startup facts: {error:?}"))?;
    let arm = &catalog
        .methods()
        .iter()
        .find(|method| method.id.0.as_ref() == method_id)
        .ok_or_else(|| format!("no selected startup method {method_id}"))?
        .tick_arm;
    let native_arm = arm
        .for_tool(tool)
        .map(|fact| fact.native_arm)
        .or(arm.native_arm)
        .ok_or_else(|| format!("no selected native-arm offset for {method_id} and tool {tool}"))?;
    // Start first emits the ordinary click. Allow its real client-to-server
    // window, then the content's native roll delay, before expecting Knife.
    Ok(start_edges + 1 + u32::from(native_arm))
}
