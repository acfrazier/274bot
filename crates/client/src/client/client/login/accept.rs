use super::super::*;

pub(super) fn cold_login(
    client: &mut Client,
    mut stream: ClientStream,
    reconnect: bool,
) -> Result<(), LoginError> {
    client.staffmodlevel = read_accept(client, &mut stream, reconnect)?;
    client.mouse_tracked = read_accept(client, &mut stream, reconnect)? == 1;
    stream.set_deadline(None).map_err(|error| {
        client.fail_title_login(io_error(LoginStage::ReadAccept, &error), reconnect)
    })?;
    reset_cold_session(client);
    client.stream = Some(stream);
    Ok(())
}

pub(super) fn reconnect_login(
    client: &mut Client,
    mut stream: ClientStream,
    reconnect: bool,
) -> Result<(), LoginError> {
    stream.set_deadline(None).map_err(|error| {
        client.fail_title_login(io_error(LoginStage::ReadResponse, &error), reconnect)
    })?;
    reset_common_session(client);
    client.reboot_timer = 0;
    client.menu_num_entries = 0;
    client.scene_load_start_time = Instant::now();
    finish_session(client);
    client.stream = Some(stream);
    Ok(())
}

fn read_accept(
    client: &mut Client,
    stream: &mut ClientStream,
    reconnect: bool,
) -> Result<i32, LoginError> {
    stream.read().map_err(|error| {
        client.fail_title_login(io_error(LoginStage::ReadAccept, &error), reconnect)
    })
}

fn reset_cold_session(client: &mut Client) {
    if !client.revision.is_377() {
        client.cold_login_input_289();
    } else if client.revision.is_377() {
        client.cold_login_input_377();
    }
    client.ingame = true;
    reset_packet_state(client);
    client.reboot_timer = 0;
    client.logout_timer = 0;
    reset_input_state(client);
    client.last_outbound = Instant::now();
    client.session_exit_reason = None;
    client.begin_session_frames();
    reset_hud_state(client);
    reset_operation_state(client);
    reset_chat_state(client);
    reset_cold_login_state(client);
}

fn reset_common_session(client: &mut Client) {
    client.ingame = true;
    reset_packet_state(client);
    client.last_outbound = Instant::now();
    client.session_exit_reason = None;
    client.begin_session_frames();
}

fn reset_packet_state(client: &mut Client) {
    client.out.pos = 0;
    client.r#in.pos = 0;
    client.ptype = -1;
    client.ptype0 = -1;
    client.ptype1 = -1;
    client.ptype2 = -1;
    client.psize = 0;
    client.last_response = Some(Instant::now());
}

fn reset_input_state(client: &mut Client) {
    client.hint_type = 0;
    client.menu_num_entries = 0;
    client.is_menu_open = false;
    client.use_mode = 0;
    client.target_mode = 0;
    client.scene_state = 0;
    client.wave_count = 0;
    client.minimap_state = 0;
    client.main_overlay_id = -1;
    client.dialog_input_open = false;
    client.resumed_pause_button = false;
}

fn reset_hud_state(client: &mut Client) {
    client.active_icon = 3;
    client.side_modal_id = -1;
    client.chat_modal_id = -1;
    client.main_modal_id = -1;
    client.clear_fullscreen_interfaces_377();
    client.last_login_377 = None;
    client.tut_com_id = -1;
    client.tut_com_message = None;
    client.tut_flash_icon = -1;
    client.in_multizone = 0;
}

fn reset_operation_state(client: &mut Client) {
    client.oplogic1 = 0;
    client.oplogic2 = 0;
    client.oplogic3 = 0;
    client.oplogic4 = 0;
    client.oplogic5 = 0;
    client.oplogic6 = 0;
    client.oplogic7 = 0;
    client.oplogic8 = 0;
    client.oplogic9 = 0;
    client.minimap_level = -1;
    client.minimap_flag_x = 0;
    client.minimap_flag_z = 0;
    client.try_move_path.clear();
}

fn reset_chat_state(client: &mut Client) {
    for entry in client.chat_text.iter_mut() {
        *entry = String::new();
    }
    client.gens.chat += 1;
    client.redraw_frame = true;
    client.redraw_side = true;
    client.redraw_icons = true;
}

fn reset_cold_login_state(client: &mut Client) {
    client.player_count = 0;
    client.npc_count = 0;
    for slot in client.players.iter_mut() {
        *slot = None;
    }
    for slot in client.npc.iter_mut() {
        *slot = None;
    }
    for slot in client.player_appearance_buffer.iter_mut() {
        *slot = None;
    }
    client.reset_idk_design();
    client.player_op = Default::default();
    client.player_op_priority = Default::default();
    let player = ClientPlayer::default();
    client.players[LOCAL_PLAYER_INDEX as usize] = Some(Box::new(player.clone()));
    client.local_player = Some(player);
    finish_session(client);
}

fn finish_session(client: &mut Client) {
    client.reset_packet_observations();
    client.gens.session = client.gens.session.wrapping_add(1);
    #[cfg(feature = "scenario-observe")]
    client.reset_decoded_domain_counters();
    client.session_start_gens = client.gens;
}
