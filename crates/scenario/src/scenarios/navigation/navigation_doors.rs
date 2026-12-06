use super::*;

/// Single-close recovery at the Catherby range-house door. Pause the armed
/// follow when the walker sees its first Open take effect. Resume that same
/// follow only after the companion's one Close takes effect on both clients.
pub(crate) fn nav_door_scenario() -> Scenario {
    let recovery = Arc::new(Mutex::new(DoorRecovery::default()));
    let walker = Arc::clone(&recovery);
    let observed = Arc::clone(&recovery);
    let summary = Arc::clone(&recovery);
    let arrive = Proof::Arrived {
        x: DEST.x,
        z: DEST.z,
        level: DEST.level,
    };
    let outside = Proof::Arrived {
        x: OUTSIDE.x,
        z: OUTSIDE.z,
        level: OUTSIDE.level,
    };
    Scenario {
        name: "nav_door",
        seed: Seed {
            profiles: vec![("test", "test"), ("test2", "test2")],
            mainland: true,
        },
        steps: vec![
            Step {
                name: "tele the walker to the Catherby outside stand",
                kind: StepKind::Perform {
                    // Return true on send: the cheat is queued through the
                    // ISAAC sink, the arm waits for the tele to land.
                    send: Box::new(|c, _| cheat(c, WALKER_TELE).is_sent()),
                },
                wait: Wait {
                    arm: outside,
                    budget_ticks: 120,
                },
            },
            Step {
                name: "start with the range-house door closed",
                kind: StepKind::Perform {
                    send: Box::new(|c, _| match live_door_leaf(c) {
                        Some(CLOSED_ID) => true,
                        // The previous run may have left the real door open.
                        Some(OPEN_ID) => op_loc(c, OPEN_DOOR.x, OPEN_DOOR.z, OPEN_ID),
                        _ => false,
                    }),
                },
                wait: Wait {
                    arm: Proof::LocIdNear {
                        id: CLOSED_ID,
                        x: DOOR.x,
                        z: DOOR.z,
                        level: DOOR.level,
                        radius: 0,
                    },
                    budget_ticks: 120,
                },
            },
            Step {
                name: "return to the outside stand after door setup",
                kind: StepKind::Perform {
                    send: Box::new(|c, _| {
                        door_client_tile(c) == Some(OUTSIDE) || cheat(c, WALKER_TELE).is_sent()
                    }),
                },
                wait: Wait {
                    arm: outside,
                    budget_ticks: 120,
                },
            },
            Step {
                name: "follow through the range-house door",
                kind: StepKind::FollowWhen {
                    dest: DEST,
                    may_poll: Box::new(move |c, snapshot| {
                        let mut state = walker.lock().expect("door recovery witness mutex");
                        let before = *state;
                        let here = door_client_tile(c);
                        let poll = state.walker_poll(
                            live_door_leaf(c),
                            here,
                            snapshot.chat_lines(),
                            || cheat(c, "getvar runemysteries").is_sent(),
                        );
                        if debug_enabled() && *state != before {
                            eprintln!("[nav-door] walker {before:?} -> {state:?} at {here:?}");
                        }
                        poll
                    }),
                },
                wait: Wait {
                    arm: arrive,
                    budget_ticks: 600,
                },
            },
            Step {
                name: "verify the door recovery and crossing",
                kind: StepKind::Await {
                    evidence: "single_close_reopen_and_cross",
                    ready: Box::new(move |_| {
                        *observed.lock().expect("door recovery witness mutex")
                            == DoorRecovery::Crossed
                    }),
                    summary: Some(Box::new(move || {
                        let state = summary.lock().expect("door recovery witness mutex");
                        format!("single-close recovery: {state:?}")
                    })),
                },
                // The armed follow has terminated. Its witness cannot change
                // now, so this check needs no further observation window.
                wait: Wait {
                    arm: arrive,
                    budget_ticks: 1,
                },
            },
        ],
        proof: arrive,
        companions: vec![Companion {
            profile: 1,
            per_frame: {
                let mut slot = CloserSlot::default();
                Box::new(move |c| {
                    closer_frame(c, &mut slot, &recovery);
                    false
                })
            },
        }],
        settings: ScenarioSettings {
            full_rate: true,
            only_render_selected: false,
            nav: nav_test_paints(),
            ..Default::default()
        },
    }
}

/// West of the Heroes' Guild double doors (`herodoor_l/_r` at
/// (2902,3510)/(2902,3511), `areas_heroes_guild/scripts/heroes_entrance.rs2`).
const HERO_GUILD_OUTSIDE: WorldTile = WorldTile {
    x: 2899,
    z: 3510,
    level: 0,
};
/// Inside the guild's entrance hall, east of the doors.
const HERO_GUILD_INSIDE: WorldTile = WorldTile {
    x: 2905,
    z: 3510,
    level: 0,
};

/// The `nav_quest_door` scenario: the quest-stage door live twin. Set
/// `%heroquest` to `^hero_complete` (15) with the dev `setvar` cheat, relog
/// so the login-time quest list turns the Hero's Quest row green (as the
/// nav kit does for its transport quests), cheat-tele west of the Heroes'
/// Guild, then `Follow` inside. The guild doors open only for
/// `%heroquest >= ^hero_complete`, which the pack carries as the completed
/// "Hero's Quest" journal row, so the route's door leg exists only once
/// the journal is green; PASS is standing in the entrance hall.
pub(crate) fn nav_quest_door_scenario() -> Scenario {
    let start = HERO_GUILD_OUTSIDE;
    let dest = HERO_GUILD_INSIDE;
    Scenario {
        name: "nav_quest_door",
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps: vec![
            Step {
                name: "complete Hero's Quest and its required quests",
                kind: StepKind::Perform {
                    send: Box::new(|c, _| {
                        // quest_hero.rs2:1-7 requires these quests and either Shield of Arrav gang.
                        cheat(c, "setvar zanaris 6");
                        cheat(c, "setvar dragonquest 10");
                        cheat(c, "setvar arthur 7");
                        cheat(c, "setvar blackarmgang 4");
                        cheat(c, "setvar heroquest 15");
                        true
                    }),
                },
                wait: Wait {
                    arm: Proof::Arrived {
                        x: 3220,
                        z: 3220,
                        level: 0,
                    },
                    budget_ticks: 30,
                },
            },
            Step {
                name: "relog so the quest journal refreshes",
                kind: StepKind::Relog,
                wait: Wait {
                    arm: Proof::SideTabAvailable { index: 3 },
                    budget_ticks: 600,
                },
            },
            Step {
                name: "journal shows Hero's Quest complete",
                kind: StepKind::Perform {
                    send: Box::new(|_, _| true),
                },
                wait: Wait {
                    arm: Proof::QuestDone {
                        name: "Hero's Quest",
                    },
                    budget_ticks: 200,
                },
            },
            tele_step("tele west of the Heroes' Guild", start),
            follow_step("follow through the guild doors", dest),
        ],
        proof: Proof::Arrived {
            x: dest.x,
            z: dest.z,
            level: dest.level,
        },
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            nav: nav_test_paints(),
            deadline: Duration::from_secs(360),
            terminal_shot: Some("nav_quest_door terminal"),
            ..Default::default()
        },
    }
}

/// North-facing straight wall in `content/maps/m44_53.jm2:4200`.
const DOOR: WorldTile = WorldTile {
    x: 2816,
    z: 3438,
    level: 0,
};
// Opening moves the north-facing leaf one tile north
// (`content/scripts/doors/scripts/door_procs.rs2:1-9,21-29`).
const OPEN_DOOR: WorldTile = WorldTile {
    z: DOOR.z + 1,
    ..DOOR
};
pub(crate) const CLOSED_ID: i32 = 1530;
pub(crate) const OPEN_ID: i32 = 1531;
/// Briefed outside stand (west of pack origin 2816; on-pack fallback is
/// (2816,3436), the walkable tile south of the door).
const OUTSIDE: WorldTile = WorldTile {
    x: 2813,
    z: 3436,
    level: 0,
};
/// Inside stand, north of the door.
const DEST: WorldTile = WorldTile {
    x: 2817,
    z: 3443,
    level: 0,
};
/// `::tele` to OUTSIDE (level, mx, mz, lx, lz).
const WALKER_TELE: &str = "tele 0,43,53,61,44";
/// Inside, diagonal to the door (2817,3439) — off the 2816 corridor.
const CLOSER_STAND: WorldTile = WorldTile {
    x: 2817,
    z: 3439,
    level: 0,
};
const CLOSER_TELE: &str = "tele 0,44,53,1,47";

/// Client-cycle state of the closer companion (profile 1).
#[derive(Default)]
struct CloserSlot {
    /// First `scene_state == 2` was observed; that frame host-play still
    /// queues `mainland_hop` after `per_frame`, so the Catherby tele
    /// waits one client cycle.
    scene2_seen: bool,
    tele_sent: bool,
    last_gen: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum DoorRecovery {
    #[default]
    WaitingForCloser,
    Ready,
    DrainingOpen {
        chat_after: i32,
    },
    DrainQueryRefused,
    CloseReady,
    CloseSent,
    CloseRefused,
    CloseConfirmed,
    Reopening,
    Reopened,
    Crossed,
}

/// True when this chat line is a `get runemysteries: <n>` reply newer than `chat_after`.
fn is_runemysteries_reply(line: &ChatLineView, chat_after: i32) -> bool {
    line.sequence > chat_after
        && line.type_ == 0
        && line
            .text
            .strip_prefix("get runemysteries: ")
            .is_some_and(|value| value.parse::<i32>().is_ok())
}
impl DoorRecovery {
    fn walker_poll(
        &mut self,
        leaf: Option<i32>,
        here: Option<WorldTile>,
        chat: &[ChatLineView],
        query: impl FnOnce() -> bool,
    ) -> bool {
        match (*self, leaf) {
            (Self::Ready, Some(OPEN_ID)) => {
                // DoorRetry can resend an unanswered Open at +2 game ticks
                // (nav-executor transport_hop.rs:662-673,709-718). Freeze the
                // traveller now, but drain its earlier sends before Close.
                // The engine decodes the read-only getvar after prior Open
                // packets in stream order (NetworkPlayer.ts:55-138). It
                // writes the reply during input (ClientCheatHandler.ts:306-318,
                // NetworkPlayer.ts:191-226, TcpClientSocket.ts:15-17).
                // TCP data enters the input buffer only between synchronous
                // ticks (World.ts:341-509, TcpServer.ts:24-31, app.ts:36-39).
                // Thus the Close can be decoded only in a later tick.
                // Before the door opens, each Open replaces the one pending
                // interaction. After it opens, the engine rejects Open for
                // the missing closed leaf (OpLocHandler.ts:30-35,53-54).
                let chat_after = chat.first().map_or(0, |line| line.sequence);
                *self = if query() {
                    Self::DrainingOpen { chat_after }
                } else {
                    Self::DrainQueryRefused
                };
                false
            }
            (Self::DrainingOpen { chat_after }, Some(OPEN_ID))
                if chat
                    .iter()
                    .any(|line| is_runemysteries_reply(line, chat_after)) =>
            {
                *self = Self::CloseReady;
                false
            }
            (Self::CloseConfirmed, Some(CLOSED_ID)) => {
                // Do not resume on a stale open read from before Close.
                *self = Self::Reopening;
                true
            }
            (Self::Reopening, Some(OPEN_ID)) => {
                *self = Self::Reopened;
                true
            }
            (Self::Reopened, _) if here == Some(OPEN_DOOR) => {
                *self = Self::Crossed;
                true
            }
            (Self::Ready | Self::Reopening, Some(CLOSED_ID))
            | (Self::Reopened | Self::Crossed, _) => true,
            _ => false,
        }
    }

    fn closer_poll(&mut self, leaf: Option<i32>, send: impl FnOnce() -> bool) {
        match (*self, leaf) {
            (Self::CloseReady, Some(OPEN_ID)) => {
                *self = if send() {
                    Self::CloseSent
                } else {
                    Self::CloseRefused
                };
            }
            (Self::CloseSent, Some(CLOSED_ID)) => *self = Self::CloseConfirmed,
            _ => {}
        }
    }
}

fn closer_frame(c: &mut Client, s: &mut CloserSlot, recovery: &Mutex<DoorRecovery>) {
    let Some(here) = door_client_tile(c) else {
        return;
    };
    if stage_closer_tele(c, here, s) || c.scene_state != 2 || c.gens.player == s.last_gen {
        return;
    }
    s.last_gen = c.gens.player;
    let mut state = recovery.lock().expect("door recovery witness mutex");
    let before = *state;
    if before == DoorRecovery::WaitingForCloser && here == CLOSER_STAND {
        *state = DoorRecovery::Ready;
    }
    if matches!(before, DoorRecovery::CloseReady | DoorRecovery::CloseSent) {
        // OP_LOC1 swaps the leaf without p_delay for straight walls. Wait
        // for the closed leaf on a later PLAYER_INFO, not a timer or the
        // accepted send (`content/scripts/doors/scripts/doors.rs2:1-2,10-37`).
        state.closer_poll(live_door_leaf(c), || {
            op_loc(c, OPEN_DOOR.x, OPEN_DOOR.z, OPEN_ID)
        });
    }
    if debug_enabled() && *state != before {
        eprintln!(
            "[nav-door] closer {before:?} -> {state:?} at player generation {}",
            s.last_gen
        );
    }
}

/// Host-play queues `mainland_hop` *after* `per_frame` on the first
/// `scene_state == 2`. Skip that frame; Catherby-tele only once `here` is
/// the Lumbridge courtyard (or `x > 3100` and not already at Catherby).
fn stage_closer_tele(c: &mut Client, here: WorldTile, s: &mut CloserSlot) -> bool {
    if at_catherby(here) || s.tele_sent {
        return false;
    }
    if c.scene_state != 2 {
        return false;
    }
    if !s.scene2_seen {
        s.scene2_seen = true;
        return false;
    }
    if !at_lumbridge(here) && here.x <= 3100 {
        if debug_enabled() {
            eprintln!(
                "[nav-closer] waiting mainland, here={here:?} scene={}",
                c.scene_state
            );
        }
        return false;
    }
    if debug_enabled() {
        eprintln!("[nav-closer] tele {CLOSER_TELE} from {here:?}");
    }
    cheat(c, CLOSER_TELE);
    s.tele_sent = true;
    true
}

fn door_client_tile(c: &Client) -> Option<WorldTile> {
    let (x, z) = c.local_route()?;
    let (bx, bz) = c.build_base();
    Some(WorldTile {
        x: bx + x,
        z: bz + z,
        level: c.minusedlevel,
    })
}

fn typecode_leaf_bits(tc: i32) -> i32 {
    (tc >> 14) & 0x7fff
}

fn live_door_leaf(c: &Client) -> Option<i32> {
    let (bx, bz) = c.build_base();
    door_leaf(|x, z| c.loc_typecode(x - bx, z - bz).map(typecode_leaf_bits))
}

pub(crate) fn door_leaf(lookup: impl Fn(i32, i32) -> Option<i32>) -> Option<i32> {
    let closed = lookup(DOOR.x, DOOR.z) == Some(CLOSED_ID);
    let open = lookup(OPEN_DOOR.x, OPEN_DOOR.z) == Some(OPEN_ID);
    match (closed, open) {
        (true, false) => Some(CLOSED_ID),
        (false, true) => Some(OPEN_ID),
        _ => None,
    }
}

fn at_lumbridge(here: WorldTile) -> bool {
    here.x >= 3200 && here.x < 3264 && here.z >= 3200 && here.z < 3264
}

fn at_catherby(here: WorldTile) -> bool {
    here.x >= 2800 && here.x < 2860 && here.z >= 3420 && here.z < 3460
}
