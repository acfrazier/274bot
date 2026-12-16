use std::cell::Cell;
use std::time::Duration;

use crate::TitleWait;
use client_adapter::config::IfType;
use client_adapter::Client;

use crate::play_login::{should_handshake, tick_flags, transfer_countdown_message, SlotArm};

use super::frame::{SlotFrame, SlotFrameInput};

/// Return the live client pump to its slot owner for Stop or for a newly
/// eligible host-owned handshake. Login itself remains outside the pump.
pub(super) fn slot_client_pump_should_exit(
    client: &mut Client,
    ifaces: &[Option<Box<IfType>>],
    arm: &SlotArm,
) -> bool {
    tick_flags(client, ifaces, arm) || (!client.ingame && should_handshake(arm, client.ingame))
}

/// What keeps one slot's idle scheduler ticking: a running script or a
/// delivered frame (also while paused: one callback per 20 ms client loop).
pub(super) struct SlotTickBusy {
    pub(super) script_running: bool,
    pub(super) frame_delivered: bool,
}

impl SlotTickBusy {
    pub(super) fn is_busy(&self) -> bool {
        self.script_running || self.frame_delivered
    }
}

/// One login wait's title frames: the pump's frame on this slot's client,
/// with the per-frame hook it runs on a logged-out title.
pub(super) fn title_frames<'a>(
    wait: &'a mut TitleWait,
    client: &'a mut Client,
    username: &'a str,
    slot_frame: &'a SlotFrame,
    countdown: Option<(&'a Cell<Option<u64>>, &'a str)>,
) -> impl FnMut() -> Duration + 'a {
    let mut displayed_countdown: Option<u64> = None;
    move || {
        run_title_wait_frame(
            wait,
            client,
            username,
            slot_frame,
            countdown,
            &mut displayed_countdown,
        )
    }
}

/// Run one title-wait frame: refresh the transfer countdown title, then the
/// pump's frame with this slot's hold frame as its per-frame hook.
fn run_title_wait_frame(
    wait: &mut TitleWait,
    client: &mut Client,
    username: &str,
    slot_frame: &SlotFrame,
    countdown: Option<(&Cell<Option<u64>>, &str)>,
    displayed_countdown: &mut Option<u64>,
) -> Duration {
    if let Some((countdown, mes1)) = countdown {
        if let Some(remaining) = countdown.get() {
            update_transfer_title(client, mes1, remaining, displayed_countdown);
        }
    }
    wait.frame(client, username, |c| {
        slot_frame(
            c,
            username,
            SlotFrameInput {
                hold: true,
                ..SlotFrameInput::default()
            },
        )
    })
}

/// Say on the hosted title why the login waits, in the two Java message
/// lines its chrome draws; two empty lines restore the welcome text.
/// Unchanged lines are not rewritten.
pub(super) fn show_title_message(client: &mut Client, mes1: &str, mes2: &str) {
    if client.login_mes1 != mes1 {
        client.login_mes1.clear();
        client.login_mes1.push_str(mes1);
    }
    if client.login_mes2 != mes2 {
        client.login_mes2.clear();
        client.login_mes2.push_str(mes2);
    }
}

fn update_transfer_title(
    client: &mut Client,
    mes1: &str,
    remaining: u64,
    displayed: &mut Option<u64>,
) -> bool {
    if *displayed == Some(remaining) {
        return false;
    }
    let mes2 = transfer_countdown_message(remaining);
    show_title_message(client, mes1, &mes2);
    *displayed = Some(remaining);
    true
}
