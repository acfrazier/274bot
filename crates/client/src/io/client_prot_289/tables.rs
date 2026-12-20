use super::{ClientProt, ClientProt289};
use crate::io::ClientProt377;

pub(super) const R377: &[(i32, ClientProt)] = &[
    (ClientProt::NO_TIMEOUT.id, ClientProt377::NO_TIMEOUT),
    (
        ClientProt::MAP_BUILD_COMPLETE.id,
        ClientProt377::MAP_BUILD_COMPLETE,
    ),
    (ClientProt::IF_BUTTON.id, ClientProt377::IF_BUTTON),
    (ClientProt::IDLE_TIMER.id, ClientProt377::IDLE_TIMER),
    (
        ClientProt::RESUME_PAUSEBUTTON.id,
        ClientProt377::RESUME_PAUSEBUTTON,
    ),
    (ClientProt::CLOSE_MODAL.id, ClientProt377::CLOSE_MODAL),
    (
        ClientProt::RESUME_P_COUNTDIALOG.id,
        ClientProt377::RESUME_P_COUNTDIALOG,
    ),
    (ClientProt::TUT_CLICKSIDE.id, ClientProt377::TUT_CLICKSIDE),
    (ClientProt::IDK_SAVEDESIGN.id, ClientProt377::IDK_SAVEDESIGN),
    (ClientProt::CHAT_SETMODE.id, ClientProt377::CHAT_SETMODE),
    (ClientProt::FRIENDLIST_ADD.id, ClientProt377::FRIENDLIST_ADD),
    (ClientProt::FRIENDLIST_DEL.id, ClientProt377::FRIENDLIST_DEL),
    (ClientProt::IGNORELIST_ADD.id, ClientProt377::IGNORELIST_ADD),
    (ClientProt::IGNORELIST_DEL.id, ClientProt377::IGNORELIST_DEL),
    (ClientProt::CLIENT_CHEAT.id, ClientProt377::CLIENT_CHEAT),
];

pub(super) const R289: &[(i32, ClientProt)] = &[
    (ClientProt::NO_TIMEOUT.id, ClientProt289::NO_TIMEOUT),
    (ClientProt::IDLE_TIMER.id, ClientProt289::IDLE_TIMER),
    (
        ClientProt::EVENT_MOUSE_CLICK.id,
        ClientProt289::EVENT_MOUSE_CLICK,
    ),
    (
        ClientProt::EVENT_MOUSE_MOVE.id,
        ClientProt289::EVENT_MOUSE_MOVE,
    ),
    (
        ClientProt::EVENT_APPLET_FOCUS.id,
        ClientProt289::EVENT_APPLET_FOCUS,
    ),
    (
        ClientProt::EVENT_CAMERA_POSITION.id,
        ClientProt289::EVENT_CAMERA_POSITION,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC1.id,
        ClientProt289::ANTICHEAT_OPLOGIC1,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC2.id,
        ClientProt289::ANTICHEAT_OPLOGIC2,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC3.id,
        ClientProt289::ANTICHEAT_OPLOGIC3,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC4.id,
        ClientProt289::ANTICHEAT_OPLOGIC4,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC5.id,
        ClientProt289::ANTICHEAT_OPLOGIC5,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC6.id,
        ClientProt289::ANTICHEAT_OPLOGIC6,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC7.id,
        ClientProt289::ANTICHEAT_OPLOGIC7,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC8.id,
        ClientProt289::ANTICHEAT_OPLOGIC8,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC9.id,
        ClientProt289::ANTICHEAT_OPLOGIC9,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC1.id,
        ClientProt289::ANTICHEAT_CYCLELOGIC1,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC2.id,
        ClientProt289::ANTICHEAT_CYCLELOGIC2,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC3.id,
        ClientProt289::ANTICHEAT_CYCLELOGIC3,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC4.id,
        ClientProt289::ANTICHEAT_CYCLELOGIC4,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC5.id,
        ClientProt289::ANTICHEAT_CYCLELOGIC5,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC6.id,
        ClientProt289::ANTICHEAT_CYCLELOGIC6,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC7.id,
        ClientProt289::ANTICHEAT_CYCLELOGIC7,
    ),
    (ClientProt::OPOBJ1.id, ClientProt289::OPOBJ1),
    (ClientProt::OPOBJ2.id, ClientProt289::OPOBJ2),
    (ClientProt::OPOBJ3.id, ClientProt289::OPOBJ3),
    (ClientProt::OPOBJ4.id, ClientProt289::OPOBJ4),
    (ClientProt::OPOBJ5.id, ClientProt289::OPOBJ5),
    (ClientProt::OPOBJT.id, ClientProt289::OPOBJT),
    (ClientProt::OPOBJU.id, ClientProt289::OPOBJU),
    (ClientProt::OPNPC1.id, ClientProt289::OPNPC1),
    (ClientProt::OPNPC2.id, ClientProt289::OPNPC2),
    (ClientProt::OPNPC3.id, ClientProt289::OPNPC3),
    (ClientProt::OPNPC4.id, ClientProt289::OPNPC4),
    (ClientProt::OPNPC5.id, ClientProt289::OPNPC5),
    (ClientProt::OPNPCT.id, ClientProt289::OPNPCT),
    (ClientProt::OPNPCU.id, ClientProt289::OPNPCU),
    (ClientProt::OPLOC1.id, ClientProt289::OPLOC1),
    (ClientProt::OPLOC2.id, ClientProt289::OPLOC2),
    (ClientProt::OPLOC3.id, ClientProt289::OPLOC3),
    (ClientProt::OPLOC4.id, ClientProt289::OPLOC4),
    (ClientProt::OPLOC5.id, ClientProt289::OPLOC5),
    (ClientProt::OPLOCT.id, ClientProt289::OPLOCT),
    (ClientProt::OPLOCU.id, ClientProt289::OPLOCU),
    (ClientProt::OPPLAYER1.id, ClientProt289::OPPLAYER1),
    (ClientProt::OPPLAYER2.id, ClientProt289::OPPLAYER2),
    (ClientProt::OPPLAYER3.id, ClientProt289::OPPLAYER3),
    (ClientProt::OPPLAYER4.id, ClientProt289::OPPLAYER4),
    (ClientProt::OPPLAYER5.id, ClientProt289::OPPLAYER5),
    (ClientProt::OPPLAYERT.id, ClientProt289::OPPLAYERT),
    (ClientProt::OPPLAYERU.id, ClientProt289::OPPLAYERU),
    (ClientProt::OPHELD1.id, ClientProt289::OPHELD1),
    (ClientProt::OPHELD2.id, ClientProt289::OPHELD2),
    (ClientProt::OPHELD3.id, ClientProt289::OPHELD3),
    (ClientProt::OPHELD4.id, ClientProt289::OPHELD4),
    (ClientProt::OPHELD5.id, ClientProt289::OPHELD5),
    (ClientProt::OPHELDT.id, ClientProt289::OPHELDT),
    (ClientProt::OPHELDU.id, ClientProt289::OPHELDU),
    (ClientProt::INV_BUTTON1.id, ClientProt289::INV_BUTTON1),
    (ClientProt::INV_BUTTON2.id, ClientProt289::INV_BUTTON2),
    (ClientProt::INV_BUTTON3.id, ClientProt289::INV_BUTTON3),
    (ClientProt::INV_BUTTON4.id, ClientProt289::INV_BUTTON4),
    (ClientProt::INV_BUTTON5.id, ClientProt289::INV_BUTTON5),
    (ClientProt::IF_BUTTON.id, ClientProt289::IF_BUTTON),
    (
        ClientProt::RESUME_PAUSEBUTTON.id,
        ClientProt289::RESUME_PAUSEBUTTON,
    ),
    (ClientProt::CLOSE_MODAL.id, ClientProt289::CLOSE_MODAL),
    (
        ClientProt::RESUME_P_COUNTDIALOG.id,
        ClientProt289::RESUME_P_COUNTDIALOG,
    ),
    (ClientProt::TUT_CLICKSIDE.id, ClientProt289::TUT_CLICKSIDE),
    (
        ClientProt::MAP_BUILD_COMPLETE.id,
        ClientProt289::MAP_BUILD_COMPLETE,
    ),
    (ClientProt::MOVE_OPCLICK.id, ClientProt289::MOVE_OPCLICK),
    (ClientProt::REPORT_ABUSE.id, ClientProt289::SEND_SNAPSHOT),
    (
        ClientProt::MOVE_MINIMAPCLICK.id,
        ClientProt289::MOVE_MINIMAPCLICK,
    ),
    (ClientProt::INV_BUTTOND.id, ClientProt289::INV_BUTTOND),
    (ClientProt::IGNORELIST_DEL.id, ClientProt289::IGNORELIST_DEL),
    (ClientProt::IGNORELIST_ADD.id, ClientProt289::IGNORELIST_ADD),
    (ClientProt::IDK_SAVEDESIGN.id, ClientProt289::IDK_SAVEDESIGN),
    (ClientProt::CHAT_SETMODE.id, ClientProt289::CHAT_SETMODE),
    (
        ClientProt::MESSAGE_PRIVATE.id,
        ClientProt289::MESSAGE_PRIVATE,
    ),
    (ClientProt::FRIENDLIST_DEL.id, ClientProt289::FRIENDLIST_DEL),
    (ClientProt::FRIENDLIST_ADD.id, ClientProt289::FRIENDLIST_ADD),
    (ClientProt::CLIENT_CHEAT.id, ClientProt289::CLIENT_CHEAT),
    (ClientProt::MESSAGE_PUBLIC.id, ClientProt289::MESSAGE_PUBLIC),
    (ClientProt::MOVE_GAMECLICK.id, ClientProt289::MOVE_GAMECLICK),
];

pub(super) fn map_377(id: i32) -> Option<ClientProt> {
    R377.iter()
        .find_map(|&(source, mapped)| (source == id).then_some(mapped))
}

pub(super) fn map_289(id: i32) -> Option<ClientProt> {
    R289.iter()
        .find_map(|&(source, mapped)| (source == id).then_some(mapped))
}
