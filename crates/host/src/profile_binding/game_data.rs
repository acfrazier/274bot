//! Generated game-data facts for a selection: attached only for a supported
//! server, or a public one in a runtime bind; otherwise the reason is recorded.

use super::*;

/// Attach the selected revision's facts for a supported server.
pub(super) fn attach_game_data(
    selection: &ProfileSelection,
    runtime: bool,
) -> Result<
    (
        Option<Arc<api::game_data::SelectedGameData>>,
        GameDataStatus,
    ),
    String,
> {
    let public = selection.transport() == Transport::Wss;
    if !(selection.supported_server || (runtime && public)) {
        return Ok((
            None,
            GameDataStatus::Unsupported {
                reason: unsupported_reason(selection),
            },
        ));
    }
    Ok((
        Some(
            api::game_data::for_revision(selection.revision())
                .map_err(|error| error.to_string())?,
        ),
        GameDataStatus::Attached,
    ))
}

/// Which supported-server condition this selection failed. Only called
/// when `supported_server` is false.
/// Which supported-server condition this selection failed. Only called
/// when `supported_server` is false.
fn unsupported_reason(selection: &ProfileSelection) -> String {
    let endpoints = format!(
        "{}:{} / {}:{}",
        selection.game_host, selection.game_port, selection.asset_host, selection.asset_port
    );
    if selection.transport() == Transport::Wss {
        return format!("public endpoint {endpoints} is not a bundled WSS preset world");
    }
    if !(crate::is_loopback_host(&selection.game_host)
        && crate::is_loopback_host(&selection.asset_host))
    {
        return format!("endpoint {endpoints} is not loopback");
    }
    let world_json = selection.engine_dir.join("data/config/world.json");
    match &selection.world_members {
        WorldMembersFact::Known {
            source: WorldMembersSource::LocalWorldJson { .. },
            ..
        } => format!("local endpoint {endpoints} did not qualify"),
        WorldMembersFact::Known { source, .. } => format!(
            "explicit endpoint flags need the guarded local world.json ({}), but world membership came from {source:?}",
            world_json.display()
        ),
        WorldMembersFact::Unknown => format!(
            "explicit endpoint flags need a guarded local world.json (revision {}, boolean node.members) at {}; none usable",
            selection.revision().as_i32(),
            world_json.display()
        ),
    }
}
