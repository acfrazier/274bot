use crate::client::client::Client;
use crate::dash3d::ClientEntity;
use crate::render::Renderer;

pub(super) struct OverlayEntity<'a> {
    pub(super) entity: &'a ClientEntity,
    pub(super) ready: bool,
    pub(super) chat_name: Option<&'a str>,
    pub(super) headicons: u8,
    pub(super) pk_icon_377: i8,
    pub(super) prayer_icon_377: i8,
    pub(super) npc_type: Option<usize>,
}

pub(super) fn overlay_entity<'a>(
    client: &'a Client,
    index: i32,
    player_count: i32,
) -> Option<OverlayEntity<'a>> {
    if index == -1 {
        let player = client.local_player.as_ref()?;
        return Some(OverlayEntity {
            entity: &player.entity,
            ready: player.is_ready(),
            chat_name: player.name.as_deref(),
            headicons: player.headicons,
            pk_icon_377: player.pk_icon_377,
            prayer_icon_377: player.prayer_icon_377,
            npc_type: None,
        });
    }
    if index < player_count {
        let &player_id = client.player_ids.get(index as usize)?;
        let player = client
            .players
            .get(player_id as usize)
            .and_then(|player| player.as_ref())?;
        return Some(OverlayEntity {
            entity: &player.entity,
            ready: player.is_ready(),
            chat_name: player.name.as_deref(),
            headicons: player.headicons,
            pk_icon_377: player.pk_icon_377,
            prayer_icon_377: player.prayer_icon_377,
            npc_type: None,
        });
    }
    let &npc_id = client.npc_ids.get((index - player_count) as usize)?;
    let npc = client
        .npc
        .get(npc_id as usize)
        .and_then(|npc| npc.as_ref())?;
    Some(OverlayEntity {
        entity: &npc.entity,
        ready: npc.is_ready(),
        chat_name: None,
        headicons: 0,
        pk_icon_377: -1,
        prayer_icon_377: -1,
        npc_type: npc.r#type,
    })
}

pub(super) fn project_entity(
    renderer: &mut Renderer,
    client: &Client,
    entity: &ClientEntity,
    height: i32,
) -> (i32, i32) {
    let (px, py) = renderer.project_overlay(client, entity.x, entity.z, height);
    renderer.project_x = px;
    renderer.project_y = py;
    (px, py)
}
