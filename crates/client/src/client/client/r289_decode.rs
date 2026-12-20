// R289 packet decoding.
use super::*;

impl R289Operation {
    pub(crate) fn decode(client: &Client, ptype: i32, payload: &mut Packet) -> Option<Self> {
        if let Some(operation) = misc_289::MiscOperation::decode(client, ptype, payload) {
            assert_eq!(payload.available(), 0, "unconsumed miscellaneous frame");
            return Some(Self::Misc(operation));
        }
        let operation = Self::decode_known(client, ptype, payload)?;
        assert_eq!(payload.available(), 0, "unconsumed Section A frame");
        Some(operation)
    }

    fn decode_known(client: &Client, ptype: i32, payload: &mut Packet) -> Option<Self> {
        let Some(operation) = Self::decode_core(client, ptype, payload) else {
            return Self::decode_category(ptype, payload);
        };
        Some(operation)
    }

    fn decode_category(ptype: i32, payload: &mut Packet) -> Option<Self> {
        let operation = match ptype {
            ServerProt289::UPDATE_IGNORELIST | ServerProt289::MESSAGE_PRIVATE => {
                Self::decode_private_social(ptype, payload)
            }
            ServerProt289::UPDATE_FRIENDLIST
            | ServerProt289::FRIENDLIST_LOADED
            | ServerProt289::CHAT_FILTER_SETTINGS
            | ServerProt289::MESSAGE_GAME
            | ServerProt289::SET_PLAYER_OP => Self::decode_social(ptype, payload),
            ServerProt289::TUT_OPEN
            | ServerProt289::IF_CLOSE
            | ServerProt289::P_COUNTDIALOG
            | ServerProt289::IF_OPENMAIN_SIDE
            | ServerProt289::IF_OPENCHAT
            | ServerProt289::IF_OPENMAIN
            | ServerProt289::IF_OPENOVERLAY
            | ServerProt289::IF_OPENSIDE => Self::decode_interface_open(ptype, payload),
            ServerProt289::IF_SETTEXT
            | ServerProt289::IF_SETTAB
            | ServerProt289::IF_SETPOSITION
            | ServerProt289::IF_SETHIDE
            | ServerProt289::IF_SETCOLOUR
            | ServerProt289::TUT_FLASH
            | ServerProt289::IF_SETSCROLLPOS
            | ServerProt289::IF_SETTAB_ACTIVE => Self::decode_interface_set(ptype, payload),
            ServerProt289::IF_SETOBJECT
            | ServerProt289::IF_SETPLAYERHEAD
            | ServerProt289::IF_SETANIM
            | ServerProt289::IF_SETMODEL
            | ServerProt289::IF_SETNPCHEAD => Self::decode_interface_model(ptype, payload),
            ServerProt289::UPDATE_INV_STOP_TRANSMIT
            | ServerProt289::UPDATE_INV_FULL
            | ServerProt289::UPDATE_INV_PARTIAL => Self::decode_inventory(ptype, payload),
            _ => return None,
        };
        Some(operation)
    }

    fn decode_core(client: &Client, ptype: i32, payload: &mut Packet) -> Option<Self> {
        let operation = match ptype {
            ServerProt289::REBUILD_NORMAL => Self::Rebuild {
                zone_x: payload.g2(),
                zone_z: payload.g2(),
            },
            60
            | 71
            | 83
            | 87
            | 90
            | 91
            | 106
            | 117
            | 144
            | 155
            | 176
            | 194
            | 233
            | ServerProt289::UPDATE_ZONE_PARTIAL_ENCLOSED => {
                Self::Zones(zone_289::ZoneFrame::decode(client, ptype, payload))
            }
            ServerProt289::PLAYER_INFO | ServerProt289::NPC_INFO => {
                Self::decode_actor(client, ptype == ServerProt289::NPC_INFO, payload)
            }
            ServerProt289::RESET_ANIMS
            | ServerProt289::UPDATE_PID
            | ServerProt289::LOGOUT
            | ServerProt289::LAST_LOGIN_INFO => Self::decode_session(ptype, payload),
            ServerProt289::VARP_SMALL
            | ServerProt289::VARP_LARGE
            | ServerProt289::VARP_SYNC
            | ServerProt289::UPDATE_STAT
            | ServerProt289::UPDATE_RUNENERGY
            | ServerProt289::UPDATE_RUNWEIGHT => Self::decode_value(ptype, payload),
            _ => return None,
        };
        Some(operation)
    }

    fn decode_actor(client: &Client, is_npc: bool, payload: &mut Packet) -> Self {
        Self::Actors(actor_289::ActorFrame::decode(client, is_npc, payload))
    }

    fn decode_private_social(ptype: i32, payload: &mut Packet) -> Self {
        match ptype {
            ServerProt289::UPDATE_IGNORELIST => {
                assert_eq!(payload.available() % 8, 0, "ignore-list frame remainder");
                let count = payload.available() / 8;
                assert!(count <= 100, "ignore-list capacity");
                let mut hashes = Vec::with_capacity(count);
                for _ in 0..count {
                    hashes.push(payload.g8());
                }
                Self::Social(R289SocialOperation::IgnoreList(hashes))
            }
            ServerProt289::MESSAGE_PRIVATE => {
                assert!(payload.available() >= 13, "private message short header");
                let from = payload.g8();
                let message_id = payload.g4();
                let staff_mod_level = payload.g1();
                let start = payload.pos;
                let end = payload.frame_end().unwrap_or(payload.length());
                let body = payload.data()[start..end].to_vec();
                payload.pos = end;
                Self::Social(R289SocialOperation::Private {
                    from,
                    message_id,
                    staff_mod_level,
                    body,
                })
            }
            _ => unreachable!("private social decoder called for another frame"),
        }
    }

    fn decode_social(ptype: i32, payload: &mut Packet) -> Self {
        match ptype {
            ServerProt289::UPDATE_FRIENDLIST => Self::Social(R289SocialOperation::Friend {
                username: payload.g8(),
                world: payload.g1(),
            }),
            ServerProt289::FRIENDLIST_LOADED => {
                Self::Social(R289SocialOperation::FriendLoaded(payload.g1()))
            }
            ServerProt289::CHAT_FILTER_SETTINGS => Self::Social(R289SocialOperation::ChatFilter {
                public: payload.g1(),
                private: payload.g1(),
                trade: payload.g1(),
            }),
            ServerProt289::MESSAGE_GAME => {
                Self::Social(R289SocialOperation::MessageGame(payload.gjstr()))
            }
            ServerProt289::SET_PLAYER_OP => Self::Social(R289SocialOperation::SetPlayerOp {
                index: payload.g1(),
                priority: payload.g1(),
                option: payload.gjstr(),
            }),
            _ => unreachable!("social decoder called for a non-social frame"),
        }
    }

    fn decode_interface_open(ptype: i32, payload: &mut Packet) -> Self {
        match ptype {
            ServerProt289::TUT_OPEN => {
                Self::Interface(R289InterfaceOperation::TutOpen(payload.g2b()))
            }
            ServerProt289::IF_CLOSE => Self::Interface(R289InterfaceOperation::IfClose),
            ServerProt289::P_COUNTDIALOG => Self::Interface(R289InterfaceOperation::CountDialog),
            ServerProt289::IF_OPENMAIN_SIDE => {
                Self::Interface(R289InterfaceOperation::IfOpenMainSide {
                    main: payload.g2(),
                    side: payload.g2(),
                })
            }
            ServerProt289::IF_OPENCHAT => {
                Self::Interface(R289InterfaceOperation::IfOpenChat(payload.g2()))
            }
            ServerProt289::IF_OPENMAIN => {
                Self::Interface(R289InterfaceOperation::IfOpenMain(payload.g2()))
            }
            ServerProt289::IF_OPENOVERLAY => {
                Self::Interface(R289InterfaceOperation::IfOpenOverlay(payload.g2b()))
            }
            ServerProt289::IF_OPENSIDE => {
                Self::Interface(R289InterfaceOperation::IfOpenSide(payload.g2()))
            }
            _ => unreachable!("open-interface decoder called for another frame"),
        }
    }

    fn decode_interface_set(ptype: i32, payload: &mut Packet) -> Self {
        match ptype {
            ServerProt289::IF_SETTEXT => Self::Interface(R289InterfaceOperation::IfSetText {
                component: payload.g2(),
                text: payload.gjstr(),
            }),
            ServerProt289::IF_SETTAB => Self::Interface(R289InterfaceOperation::IfSetTab {
                component: {
                    let value = payload.g2();
                    if value == 65535 {
                        -1
                    } else {
                        value
                    }
                },
                tab: payload.g1(),
            }),
            ServerProt289::IF_SETPOSITION => {
                Self::Interface(R289InterfaceOperation::IfSetPosition {
                    component: payload.g2(),
                    x: payload.g2b(),
                    y: payload.g2b(),
                })
            }
            ServerProt289::IF_SETHIDE => Self::Interface(R289InterfaceOperation::IfSetHide {
                component: payload.g2(),
                hide: payload.g1() == 1,
            }),
            ServerProt289::IF_SETCOLOUR => Self::Interface(R289InterfaceOperation::IfSetColour {
                component: payload.g2(),
                colour: payload.g2(),
            }),
            ServerProt289::TUT_FLASH => {
                Self::Interface(R289InterfaceOperation::TutFlash(payload.g1()))
            }
            ServerProt289::IF_SETSCROLLPOS => {
                Self::Interface(R289InterfaceOperation::IfSetScrollPos {
                    component: payload.g2(),
                    position: payload.g2(),
                })
            }
            ServerProt289::IF_SETTAB_ACTIVE => {
                Self::Interface(R289InterfaceOperation::IfSetTabActive(payload.g1()))
            }
            _ => unreachable!("set-interface decoder called for another frame"),
        }
    }

    fn decode_interface_model(ptype: i32, payload: &mut Packet) -> Self {
        match ptype {
            ServerProt289::IF_SETOBJECT => Self::Interface(R289InterfaceOperation::IfSetObject {
                component: payload.g2(),
                object: payload.g2(),
                divisor: payload.g2(),
            }),
            ServerProt289::IF_SETPLAYERHEAD => {
                Self::Interface(R289InterfaceOperation::IfSetPlayerHead(payload.g2()))
            }
            ServerProt289::IF_SETANIM => Self::Interface(R289InterfaceOperation::IfSetAnim {
                component: payload.g2(),
                sequence: payload.g2b(),
            }),
            ServerProt289::IF_SETMODEL => Self::Interface(R289InterfaceOperation::IfSetModel {
                component: payload.g2(),
                model: payload.g2(),
            }),
            ServerProt289::IF_SETNPCHEAD => Self::Interface(R289InterfaceOperation::IfSetNpcHead {
                component: payload.g2(),
                npc: payload.g2(),
            }),
            _ => unreachable!("model-interface decoder called for another frame"),
        }
    }

    fn decode_inventory(ptype: i32, payload: &mut Packet) -> Self {
        match ptype {
            ServerProt289::UPDATE_INV_STOP_TRANSMIT => Self::InventoryStopTransmit {
                component: payload.g2(),
            },
            ServerProt289::UPDATE_INV_FULL => {
                let component = payload.g2();
                let count = payload.g2();
                let mut entries = Vec::with_capacity(count as usize);
                for _ in 0..count {
                    entries.push(Self::decode_inventory_entry(payload));
                }
                Self::InventoryFull { component, entries }
            }
            ServerProt289::UPDATE_INV_PARTIAL => {
                let component = payload.g2();
                let mut entries = Vec::new();
                while payload.available() != 0 {
                    let slot = if payload.data()[payload.pos] < 0x80 {
                        payload.g1()
                    } else {
                        payload.g2() - 0x8000
                    };
                    let (object, count) = Self::decode_inventory_entry(payload);
                    entries.push((slot, object, count));
                }
                Self::InventoryPartial { component, entries }
            }
            _ => unreachable!("inventory decoder called for another frame"),
        }
    }

    fn decode_session(ptype: i32, payload: &mut Packet) -> Self {
        match ptype {
            ServerProt289::RESET_ANIMS => Self::ResetAnims,
            ServerProt289::UPDATE_PID => Self::UpdatePid {
                slot: payload.g2(),
                members: payload.g1(),
            },
            ServerProt289::LOGOUT => Self::Logout,
            ServerProt289::LAST_LOGIN_INFO => Self::LastLoginInfo(LastLoginInfo {
                ip: payload.g4(),
                days: payload.g2(),
                recovery_days: payload.g1(),
                messages: payload.g2(),
                members_warning: payload.g1(),
            }),
            _ => unreachable!("session decoder called for another frame"),
        }
    }

    fn decode_value(ptype: i32, payload: &mut Packet) -> Self {
        match ptype {
            ServerProt289::VARP_SMALL => Self::VarpSmall {
                id: payload.g2(),
                value: payload.g1b(),
            },
            ServerProt289::VARP_LARGE => Self::VarpLarge {
                id: payload.g2(),
                value: payload.g4(),
            },
            ServerProt289::VARP_SYNC => Self::VarpSync,
            ServerProt289::UPDATE_STAT => Self::UpdateStat {
                stat: payload.g1(),
                xp: payload.g4(),
                level: payload.g1(),
            },
            ServerProt289::UPDATE_RUNENERGY => Self::RunEnergy(payload.g1()),
            ServerProt289::UPDATE_RUNWEIGHT => Self::RunWeight(payload.g2b()),
            _ => unreachable!("value decoder called for another frame"),
        }
    }

    fn decode_inventory_entry(payload: &mut Packet) -> (i32, i32) {
        let object = payload.g2();
        let count = match payload.g1() {
            255 => payload.g4(),
            count => count,
        };
        (object, count)
    }
}
