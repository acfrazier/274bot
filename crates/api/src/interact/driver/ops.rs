//! The driver-level operations the kernel calls: menu presses, walks, cheat
//! sends and login/logout, each routed through the [`Driver`] trait so tests
//! can record calls. A `true` return means the driver accepted the send.

use super::{Driver, MoveStep, MoveTarget, CC_LOGOUT, OFF_ISLAND_TELE, RUN_ORB_IFACE, RUN_ORB_OFF};
use crate::prot::Send;
use client::client::MiniMenuAction;

fn mark_input_activity<D: Driver + ?Sized>(driver: &mut D, accepted: bool) -> bool {
    if accepted {
        driver.note_input_activity();
    }
    accepted
}

/// Dispatch the already-prepared menu option at `slot`.
pub fn interact<D: Driver + ?Sized>(driver: &mut D, slot: i32) -> bool {
    let accepted = driver.do_action(slot);
    mark_input_activity(driver, accepted)
}

/// Press an interface button (`IF_BUTTON` on `iface_id`) via the doAction
/// path, so client-code vetoes (logout, social) still apply.
pub fn press<D: Driver + ?Sized>(driver: &mut D, iface_id: i32) -> bool {
    driver.set_menu(0, MiniMenuAction::IF_BUTTON, 0, 0, iface_id);
    let accepted = driver.do_action(0);
    mark_input_activity(driver, accepted)
}

/// Set run on (iface 153) or off (iface 152) via the `doAction` IF_BUTTON
/// path. Run state is server-echoed; the caller decides from snapshot
/// state whether to send at all.
pub fn set_run<D: Driver + ?Sized>(driver: &mut D, on: bool) -> bool {
    press(driver, if on { RUN_ORB_IFACE } else { RUN_ORB_OFF })
}

/// Walk to an absolute world tile (the `tryMove` path, plain ground walk),
/// routing from the local player. The client routes in build-area (scene)
/// coordinates — the route head already is, and the absolute target is
/// translated through [`Driver::build_base`] before `try_move`.
pub fn walk<D: Driver + ?Sized>(driver: &mut D, x: i32, z: i32) -> bool {
    walk_with_nearest(driver, x, z, false)
}

/// Walk toward an absolute world tile, accepting the client's nearest
/// reachable fallback when the exact tile is blocked.
pub fn walk_nearest<D: Driver + ?Sized>(driver: &mut D, x: i32, z: i32) -> bool {
    walk_with_nearest(driver, x, z, true)
}

fn walk_with_nearest<D: Driver + ?Sized>(
    driver: &mut D,
    x: i32,
    z: i32,
    try_nearest: bool,
) -> bool {
    let Some((px, pz)) = driver.local_route() else {
        return false;
    };
    let (bx, bz) = driver.build_base();
    let step = MoveStep {
        src_x: px,
        src_z: pz,
        dx: x - bx,
        dz: z - bz,
        try_nearest,
    };
    let accepted = driver.try_move(step, MoveTarget::default());
    mark_input_activity(driver, accepted)
}

/// Interact with a loc via OP_LOC1 through the `doAction` path. The client
/// dispatches `interact_with_loc(b, c, a, OPLOC1)` and looks up `a` with
/// `world.type_code2` (exact typecode match), so the menu carries
/// `a=typecode` (loc id in bits 14..28), `b=x`, `c=z` in scene coordinates.
/// The absolute loc tile is translated through [`Driver::build_base`].
/// When the driver has no typecode at that tile, `a` falls back to `loc_id`
/// (stub drivers).
pub fn op_loc<D: Driver + ?Sized>(driver: &mut D, x: i32, z: i32, loc_id: i32) -> bool {
    let (bx, bz) = driver.build_base();
    let sx = x - bx;
    let sz = z - bz;
    let a = driver.loc_typecode(sx, sz).unwrap_or(loc_id);
    driver.set_menu(0, MiniMenuAction::OP_LOC1, a, sx, sz);
    let accepted = driver.do_action(0);
    mark_input_activity(driver, accepted)
}

/// Close the open modal (`CLOSE_MODAL`).
pub fn close_modal<D: Driver + ?Sized>(driver: &mut D) -> bool {
    let accepted = driver.send_packet(&Send::close_modal()).is_ok();
    mark_input_activity(driver, accepted)
}

/// Answer a count dialog with `amount` (`RESUME_P_COUNTDIALOG`).
pub fn answer_count<D: Driver + ?Sized>(driver: &mut D, amount: i32) -> bool {
    if driver.send_packet(&Send::count_dialog(amount)).is_err() {
        return false;
    }
    driver.count_dialog_submitted();
    mark_input_activity(driver, true)
}

/// Queue a `CLIENT_CHEAT` (`::` command) through the ISAAC sink.
/// `cmd` is the cheat without the `::` prefix (Java `chatInput.substring(2)`).
/// `setstat <skill> 99` for the skills `[debugproc,maxme]` advances.
/// The debug heading and live nav kit share this list — never `~maxme`.
pub fn cheat<D: Driver + ?Sized>(driver: &mut D, cmd: &str) -> client::CheatSend {
    driver.send_cheat(cmd)
}

/// Whether this driver has profile admission. Connection state remains a
/// separate send-time check in the real client.
pub fn cheat_allowed(admission: client::CheatAdmission) -> bool {
    admission == client::CheatAdmission::Granted
}

/// Tutorial-skip hop used by rs2b0t `mainlandAccount`: tele off the island
/// then `setvar tutorial 1000`. Call after `ingame && scene_state == 2`.
/// Does **not** relog — side icons stay tutorial-locked until a clean
/// IF_BUTTON logout + login (scenario `StepKind::Relog`).
pub fn mainland_hop<D: Driver + ?Sized>(driver: &mut D) {
    if !cheat_allowed(driver.cheat_admission()) {
        return;
    }
    let tele = format!("tele {OFF_ISLAND_TELE}");
    cheat(driver, &tele);
    cheat(driver, "setvar tutorial 1000");
}

/// Cheat body for an absolute world tile (`tele level,mx,mz,lx,lz`).
/// Not a `~` debugproc.
pub fn tele_args(level: i32, x: i32, z: i32) -> String {
    format!(
        "tele {},{},{},{},{}",
        level,
        x.div_euclid(64),
        z.div_euclid(64),
        x.rem_euclid(64),
        z.rem_euclid(64)
    )
}

/// Skip tutorial (`setvar tutorial 1000`) and `tele` to an absolute tile,
/// sent through [`cheat`]; the host flushes after.
pub fn seed_at<D: Driver + ?Sized>(driver: &mut D, level: i32, x: i32, z: i32) {
    cheat(driver, "setvar tutorial 1000");
    cheat(driver, &tele_args(level, x, z));
}

/// Queue a login through the driver's handshake.
pub fn login<D: Driver + ?Sized>(
    driver: &mut D,
    username: &str,
    password: &str,
    reconnect: bool,
) -> bool {
    driver.login(username, password, reconnect)
}

/// The slot index of the first iface whose client code is the logout code.
pub fn logout_iface_id(ifaces: &[Option<Box<client::config::IfType>>]) -> Option<i32> {
    for (i, c) in ifaces.iter().enumerate() {
        if let Some(c) = c.as_ref() {
            if c.client_code == CC_LOGOUT {
                return Some(i as i32);
            }
        }
    }
    None
}

/// Press the logout button (IF_BUTTON on the CC_LOGOUT iface) via the
/// doAction path. Missing iface → `false`, no panic.
pub fn logout<D: Driver + ?Sized>(
    driver: &mut D,
    ifaces: &[Option<Box<client::config::IfType>>],
) -> bool {
    let Some(id) = logout_iface_id(ifaces) else {
        return false;
    };
    press(driver, id)
}
