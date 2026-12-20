// Focused Client implementation slice.
use super::*;

impl Client {
    pub fn do_scrollbar(&mut self, x: i32, y: i32, bar: Scrollbar, redraw: bool, com_id: i32) {
        let Scrollbar {
            left,
            top,
            height,
            scrollable_height,
        } = bar;
        if self.scroll_grabbed {
            self.scroll_input_padding = 32;
        } else {
            self.scroll_input_padding = 0;
        }
        self.scroll_grabbed = false;

        let com = if com_id < 0 {
            Some(&mut self.chat_interface)
        } else {
            Arc::make_mut(&mut self.ifaces_mut)
                .get_mut(com_id as usize)
                .and_then(|o| o.as_mut())
                .map(Arc::make_mut)
        };
        let Some(com) = com else {
            return;
        };

        if x >= left && x < left + 16 && y >= top && y < top + 16 {
            com.scroll_pos -= self.scroll_cycle * 4;
            if redraw {
                self.redraw_side = true;
            }
        } else if x >= left && x < left + 16 && y >= top + height - 16 && y < top + height {
            com.scroll_pos += self.scroll_cycle * 4;
            if redraw {
                self.redraw_side = true;
            }
        } else if x >= left - self.scroll_input_padding
            && x < left + self.scroll_input_padding + 16
            && y >= top + 16
            && y < top + height - 16
            && self.scroll_cycle > 0
        {
            let mut grip_size = ((height - 32) * height) / scrollable_height;
            if grip_size < 8 {
                grip_size = 8;
            }
            let grip_y = y - top - (grip_size / 2) - 16;
            let max_y = height - grip_size - 32;
            com.scroll_pos = ((scrollable_height - height) * grip_y) / max_y;
            if redraw {
                self.redraw_side = true;
            }
            self.scroll_grabbed = true;
        }
    }

    pub(crate) fn record_session_exit(&mut self, reason: SessionExitReason) {
        if self.session_exit_reason.is_none() {
            self.session_exit_reason = Some(reason);
        }
    }

    pub(crate) fn record_read_exit(&mut self, error: &io::Error) -> bool {
        let transport = self
            .stream
            .as_mut()
            .and_then(ClientStream::take_exit_reason);
        let typed = transport.is_some();
        if !typed && error.kind() == io::ErrorKind::Other {
            return false;
        }
        let reason = match transport {
            Some(StreamExitReason::WebSocketClose { code, reason }) => {
                SessionExitReason::WebSocketClose { code, reason }
            }
            Some(StreamExitReason::Tls(message)) => SessionExitReason::TlsError { message },
            Some(StreamExitReason::WebSocket(message)) => SessionExitReason::ReadError {
                kind: error.kind(),
                message,
            },
            None if error.kind() == io::ErrorKind::UnexpectedEof => SessionExitReason::ReadEof,
            None => SessionExitReason::ReadError {
                kind: error.kind(),
                message: error.to_string(),
            },
        };
        self.record_session_exit(reason);
        typed
    }

    pub(crate) fn record_write_exit(&mut self, error: &io::Error) {
        let transport = self
            .stream
            .as_mut()
            .and_then(ClientStream::take_exit_reason);
        let reason = match transport {
            Some(StreamExitReason::WebSocketClose { code, reason }) => {
                SessionExitReason::WebSocketClose { code, reason }
            }
            Some(StreamExitReason::Tls(message)) => SessionExitReason::TlsError { message },
            Some(StreamExitReason::WebSocket(message)) => SessionExitReason::WriteError {
                kind: error.kind(),
                message,
            },
            None => SessionExitReason::WriteError {
                kind: error.kind(),
                message: error.to_string(),
            },
        };
        self.record_session_exit(reason);
    }

    pub(crate) fn server_logout(&mut self) {
        self.record_session_exit(SessionExitReason::ServerLogout {
            local_idle_request_pending: self.pending_local_idle_request,
        });
        self.logout();
    }

    pub(crate) fn server_logout_289(&mut self) {
        self.server_logout();
    }

    pub(crate) fn protocol_logout(&mut self, class: &'static str) {
        self.record_session_exit(self.protocol_error(class, self.ptype));
        self.logout();
    }

    fn logout_transport(&mut self) {
        if let Some(t) = &mut self.shell.ground_trace {
            t.complete("logout");
        }
        self.r289_packet_reset = true;
        // The map is cleared below: a reconnect could not restore it.
        self.zone_replay_marks.clear();
        self.session_resumable = false;
        self.pending_local_idle_request = false;
        if let Some(mut stream) = self.stream.take() {
            stream.close();
        }
        // The engine drops the update connection on logout, so the OnDemand
        // worker must drop its stream too: a dead socket would otherwise
        // stall the next login's downloads on the 750-cycle timeout and the
        // 4 s reopen gate. The worker itself stays alive (Java `unload`
        // stops OnDemand, not `logout`).
        if let Some(od) = self.on_demand.as_ref() {
            od.drop_socket();
        }
    }

    fn logout_identity(&mut self) {
        self.ingame = false;
        self.try_move_path.clear();
        self.loginscreen = 0;
        // The hosted title shows its host-owned label from this buffer on
        // the very frame that paints the logout; only the Java form resets.
        if self.hosted_title_label().is_none() {
            self.login_user.clear();
        }
        self.login_pass.clear();
        // TS logout (Client.ts 2001-2013): drop the tutorial chat overlay
        // and flash, or a later login still draws TUT_OPEN from the
        // previous session (tabs unlocked, island modal still up).
        self.tut_com_id = -1;
        self.tut_flash_icon = -1;
    }

    fn logout_interfaces(&mut self) {
        self.chat_modal_id = -1;
        self.main_modal_id = -1;
        self.side_modal_id = -1;
        self.clear_fullscreen_interfaces_377();
        self.last_login_377 = None;
        self.reset_packet_observations();
    }

    fn logout_scene(&mut self) {
        self.clear_scene_locs();
        self.projectiles.clear();
        self.spotanims.clear();
        self.loc_changes = LinkList::new();
        self.map_build_region_377 = None;
        self.ground_obj.clear();
    }

    fn logout_social_and_audio(&mut self) {
        self.friend_server_status = 0;
        self.friend_count = 0;
        self.last_login_ip = 0;
        self.days_since_login = 0;
        self.days_since_recovery_change = 0;
        self.last_login_message_count = 0;
        self.members_warning = 0;
        self.welcome_interface_id = -1;
        self.last_login_dns_display = None;
        self.social_input_open = false;
        self.stop_midi();
        self.next_midi_song = -1;
        self.midi_song = -1;
        self.next_music_delay = 0;
        self.redraw_frame = true;
    }

    pub fn logout(&mut self) {
        self.logout_transport();
        self.logout_identity();
        self.logout_interfaces();
        self.logout_scene();
        self.logout_social_and_audio();
        // Spec: REBUILD/logout → all. T1, tcp_in T2, in-band PLAYER/NPC T2,
        // and lost_con all wipe through here; the host snapshot follows gens.
        self.bump_all_gens();
    }

    pub fn set_external_reconnect_owner(&mut self, external: bool) {
        if external {
            self.hosted_title_state |= HOST_TITLE_EXTERNAL_OWNER;
        } else {
            self.hosted_title_state = 0;
        }
    }

    pub(crate) fn external_reconnect_owner(&self) -> bool {
        self.hosted_title_state & HOST_TITLE_EXTERNAL_OWNER != 0
    }

    pub fn set_host_idle_timer(&mut self, enabled: bool) {
        if enabled {
            self.hosted_title_state |= HOST_TITLE_IDLE_TIMER;
        } else {
            self.hosted_title_state &= !HOST_TITLE_IDLE_TIMER;
        }
    }

    pub(crate) fn idle_timer_suppressed(&self) -> bool {
        self.external_reconnect_owner() && self.hosted_title_state & HOST_TITLE_IDLE_TIMER == 0
    }

    pub fn host_idle_timer(&self) -> bool {
        self.external_reconnect_owner() && !self.idle_timer_suppressed()
    }

    pub fn set_hosted_title_label(&mut self, label: Option<&str>) {
        if !self.external_reconnect_owner() {
            return;
        }
        let hosted = label.is_some();
        let label_changed = label.is_some_and(|label| self.login_user.as_str() != label);
        let was_hosted = self.hosted_title_state & HOST_TITLE_CHROME != 0;
        let changed = was_hosted != hosted || label_changed;
        if hosted {
            self.hosted_title_state |= HOST_TITLE_CHROME;
        } else {
            self.hosted_title_state &= !HOST_TITLE_CHROME;
        }
        if label_changed {
            let label = label.expect("changed label is present");
            self.login_user.clear();
            self.login_user.push_str(label);
        }
        if changed {
            self.redraw_frame = true;
        }
    }

    pub fn hosted_title_label(&self) -> Option<&str> {
        (self.external_reconnect_owner() && self.hosted_title_state & HOST_TITLE_CHROME != 0)
            .then_some(self.login_user.as_str())
    }

    pub fn take_title_login_request(&mut self) -> bool {
        let requested = self.hosted_title_state & HOST_TITLE_LOGIN_REQUESTED != 0;
        self.hosted_title_state &= !HOST_TITLE_LOGIN_REQUESTED;
        requested
    }

    pub fn lost_con(&mut self) {
        self.record_session_exit(SessionExitReason::ConnectionLost);
        if let Some(t) = &mut self.shell.ground_trace {
            t.complete("lost_connection");
        }
        if self.logout_timer > 0 {
            self.logout();
            return;
        }
        self.ingame = false;
        if self.external_reconnect_owner() {
            self.stream = None;
            self.last_response = None;
            self.session_resumable = true;
            return;
        }
        let user = self.login_user.clone();
        let pass = self.login_pass.clone();
        let _ = self.login(&user, &pass, true);
        if !self.ingame {
            self.logout();
        }
    }

    pub fn mainloop(&mut self) {
        if self.error_loading {
            return;
        }
        self.loop_cycle = self.loop_cycle.wrapping_add(1);
        if self.ingame {
            self.game_loop();
        } else {
            self.title_screen_loop();
        }
        self.on_demand_loop();
        self.music_tick();
    }
}
