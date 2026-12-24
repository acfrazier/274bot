use script::native::snapshot_source::{
    GroundItemInput, InspectHopInput, ItemRowInput, NativeFactsInput, PuzzleBoardInput,
    QuestStatusInput, ReachViewInput, RouteInspectFactsInput, RouteInspectTerminalInput,
    SceneEntityInput, SnapshotInput, StatInput, TileInput,
};
use script::native::WalkCancelReason;
use script::team::{MemberState, MemberView, SignalValue, SignalView, TeamSnapshot};

use super::VerifyWorldMode;

pub(crate) struct SyntheticWorld {
    mode: VerifyWorldMode,
    stats: Vec<StatInput<'static>>,
    inv: Vec<ItemRowInput<'static>>,
    equipment: Vec<ItemRowInput<'static>>,
    bank: Vec<ItemRowInput<'static>>,
    npcs: Vec<SceneEntityInput<'static>>,
    locs: Vec<SceneEntityInput<'static>>,
    ground: Vec<GroundItemInput<'static>>,
    quests: Vec<QuestStatusInput<'static>>,
    puzzle_items: Vec<ItemRowInput<'static>>,
    route_hops: Vec<InspectHopInput<'static>>,
    team: TeamSnapshot,
}

impl SyntheticWorld {
    pub(crate) fn build_world(mode: VerifyWorldMode) -> Self {
        Self {
            mode,
            stats: default_stats(),
            inv: default_inventory(),
            equipment: default_equipment(),
            bank: default_bank(),
            npcs: default_npcs(),
            locs: default_locs(),
            ground: default_ground(),
            quests: default_quests(),
            puzzle_items: vec![
                item(2749, "Puzzle piece", 1, 0),
                item(2750, "Puzzle piece", 1, 1),
            ],
            route_hops: default_route_hops(),
            team: default_team(),
        }
    }

    pub(crate) fn synthetic_snapshot(&self, tick: u64) -> SnapshotInput<'_> {
        SnapshotInput {
            tick,
            here: Some(TileInput {
                x: 3222,
                z: 3218,
                level: 0,
            }),
            ingame: true,
            inv: &self.inv,
            inv_size: 28,
            stats: &self.stats,
            booths: &[],
            nearest_booth: None,
            banks: &[],
            bank: &self.bank,
            bank_side: &[],
            bank_open: true,
            bank_loaded: true,
            bank_generation: 1,
            count_dialog_open: false,
            withdraw_x_result_seq: 0,
            withdraw_x_result: false,
            bank_op_result_seq: 0,
            bank_op_result: false,
            hold: false,
            ours: false,
            npcs: &self.npcs,
            locs: &self.locs,
            players: &[],
            ground: &self.ground,
            equipment: &self.equipment,
            chat_open: false,
            chat_continue: false,
            chat_text: None,
            chat_options: &[],
            side_tab: -1,
            varps: &[],
            combat_styles: &[],
            run_energy: 82,
            run_enabled: true,
            retaliate_enabled: true,
            my_name: Some("alice"),
            in_combat: false,
            animating: false,
            main_modal_id: -1,
            chat_modal_id: -1,
            make_products: &[],
            side_tab_ifaces: &[],
            spell_buttons: &[],
            chat_lines: &[],
            bank_note_on: -1,
            bank_note_off: -1,
            scene_state: 2,
            weight: 12,
            combat_level: 92,
            camera_yaw: 0,
            camera_pitch: 128,
            teleports_enabled: true,
            self_slot: 1,
            trade_offer_open: false,
            trade_confirm_open: false,
            trade_partner: None,
            trade_mine: &[],
            trade_theirs: &[],
            trade_side: &[],
            trade_accept_id: -1,
            trade_decline_id: -1,
            shop_open: false,
            shop_stock: &[],
            reach: ReachViewInput::UNAVAILABLE,
            attacked_by_player: false,
            self_target_kind: 0,
            self_target_index: -1,
            widgets: &[],
            user_move_intent_seq: 0,
            walk_outcome_cancel_reason: WalkCancelReason::default(),
        }
    }

    pub(crate) fn synthetic_facts(&self) -> NativeFactsInput<'_> {
        let (route_ok, route_reason) = match self.mode {
            VerifyWorldMode::Nominal => (true, None),
            VerifyWorldMode::NavWedge => (false, Some("blocked_door")),
        };
        NativeFactsInput {
            stats_ready: true,
            inv_ready: true,
            bank_side_ready: true,
            quest_statuses: Some(&self.quests),
            puzzle_board: Some(PuzzleBoardInput {
                component_id: 6980,
                size: 25,
                items: &self.puzzle_items,
                generation: 1,
            }),
            route_inspect: RouteInspectFactsInput {
                latest: RouteInspectTerminalInput {
                    seq: 1,
                    generation: 1,
                    request_id: 0,
                    ok: route_ok,
                    reason: route_reason,
                    bank_planned: false,
                    ticks: 14.0,
                    terminal: Some(TileInput {
                        x: 3223,
                        z: 3218,
                        level: 0,
                    }),
                    hops: &self.route_hops,
                },
                ..Default::default()
            },
            team: Some(&self.team),
            ..Default::default()
        }
    }
}

struct EntitySpec {
    index: i32,
    id: i32,
    name: &'static str,
    x: i32,
    z: i32,
    health: i32,
}

fn default_stats() -> Vec<StatInput<'static>> {
    vec![
        stat(0, "Attack", 75, 1_210_421),
        stat(1, "Defence", 70, 737_627),
        stat(2, "Strength", 78, 1_629_200),
        stat(3, "Hitpoints", 85, 3_258_594),
        stat(4, "Ranged", 75, 1_210_421),
        stat(5, "Prayer", 70, 737_627),
        stat(6, "Magic", 75, 1_210_421),
        stat(7, "Cooking", 65, 449_428),
        stat(8, "Woodcutting", 65, 449_428),
        stat(9, "Fletching", 60, 273_742),
        stat(10, "Fishing", 65, 449_428),
        stat(11, "Firemaking", 55, 166_636),
        stat(12, "Crafting", 55, 166_636),
        stat(13, "Smithing", 55, 166_636),
        stat(14, "Mining", 65, 449_428),
        stat(15, "Herblore", 50, 101_333),
        stat(16, "Agility", 55, 166_636),
        stat(17, "Thieving", 55, 166_636),
    ]
}

fn default_inventory() -> Vec<ItemRowInput<'static>> {
    vec![
        item(385, "Shark", 1, 0),
        item(385, "Shark", 1, 1),
        item(379, "Lobster", 1, 2),
        item(2434, "Prayer potion(4)", 1, 3),
        item(526, "Bones", 1, 4),
        item(1511, "Logs", 1, 5),
        item(590, "Tinderbox", 1, 6),
        item(946, "Knife", 1, 7),
        item(331, "Raw salmon", 1, 8),
        item(440, "Iron ore", 1, 9),
        item(995, "Coins", 25_000, 10),
        item(2552, "Ring of dueling(8)", 1, 11),
        item(954, "Rope", 1, 12),
        item(1333, "Rune scimitar", 1, 13),
    ]
}

fn default_equipment() -> Vec<ItemRowInput<'static>> {
    vec![
        item(1163, "Rune full helm", 1, 0),
        item(1135, "Dragonhide body", 1, 4),
        item(1333, "Rune scimitar", 1, 3),
        item(892, "Rune arrow", 250, 13),
    ]
}

fn default_bank() -> Vec<ItemRowInput<'static>> {
    vec![
        item(385, "Shark", 200, 0),
        item(379, "Lobster", 500, 1),
        item(2434, "Prayer potion(4)", 80, 2),
        item(526, "Bones", 300, 3),
        item(3144, "Cooked karambwan", 120, 4),
        item(995, "Coins", 500_000, 5),
        item(1511, "Logs", 400, 6),
        item(440, "Iron ore", 250, 7),
        item(2351, "Iron bar", 100, 8),
    ]
}

fn default_npcs() -> Vec<SceneEntityInput<'static>> {
    vec![
        entity(EntitySpec {
            index: 1,
            id: 82,
            name: "Lesser demon",
            x: 3224,
            z: 3218,
            health: 79,
        }),
        entity(EntitySpec {
            index: 2,
            id: 117,
            name: "Hill Giant",
            x: 3225,
            z: 3220,
            health: 35,
        }),
        entity(EntitySpec {
            index: 3,
            id: 81,
            name: "Cow",
            x: 3221,
            z: 3219,
            health: 8,
        }),
        entity(EntitySpec {
            index: 4,
            id: 9,
            name: "Guard",
            x: 3220,
            z: 3217,
            health: 22,
        }),
        entity(EntitySpec {
            index: 5,
            id: 1158,
            name: "Kalphite Queen",
            x: 3226,
            z: 3218,
            health: 255,
        }),
        entity(EntitySpec {
            index: 6,
            id: 520,
            name: "Shop keeper",
            x: 3223,
            z: 3216,
            health: 0,
        }),
        entity(EntitySpec {
            index: 7,
            id: 494,
            name: "Banker",
            x: 3221,
            z: 3216,
            health: 0,
        }),
    ]
}

fn default_locs() -> Vec<SceneEntityInput<'static>> {
    vec![
        entity(EntitySpec {
            index: 10,
            id: 2213,
            name: "Bank booth",
            x: 3221,
            z: 3215,
            health: 0,
        }),
        entity(EntitySpec {
            index: 11,
            id: 1281,
            name: "Oak",
            x: 3225,
            z: 3217,
            health: 0,
        }),
        entity(EntitySpec {
            index: 12,
            id: 2728,
            name: "Range",
            x: 3220,
            z: 3220,
            health: 0,
        }),
        entity(EntitySpec {
            index: 13,
            id: 1759,
            name: "Ladder",
            x: 3224,
            z: 3221,
            health: 0,
        }),
        entity(EntitySpec {
            index: 14,
            id: 1551,
            name: "Gate",
            x: 3226,
            z: 3220,
            health: 0,
        }),
        entity(EntitySpec {
            index: 15,
            id: 2783,
            name: "Anvil",
            x: 3219,
            z: 3219,
            health: 0,
        }),
        entity(EntitySpec {
            index: 16,
            id: 2092,
            name: "Rocks",
            x: 3227,
            z: 3216,
            health: 0,
        }),
    ]
}

fn default_ground() -> Vec<GroundItemInput<'static>> {
    vec![
        GroundItemInput::new(
            entity(EntitySpec {
                index: 20,
                id: 536,
                name: "Dragon bones",
                x: 3223,
                z: 3219,
                health: 0,
            }),
            1,
        ),
        GroundItemInput::new(
            entity(EntitySpec {
                index: 21,
                id: 995,
                name: "Coins",
                x: 3222,
                z: 3219,
                health: 0,
            }),
            250,
        ),
        GroundItemInput::new(
            entity(EntitySpec {
                index: 22,
                id: 526,
                name: "Bones",
                x: 3221,
                z: 3218,
                health: 0,
            }),
            1,
        ),
    ]
}

fn default_quests() -> Vec<QuestStatusInput<'static>> {
    vec![
        QuestStatusInput {
            name: "Cook's Assistant",
            status: "inProgress",
            component_id: Some(7333),
        },
        QuestStatusInput {
            name: "Dragon Slayer",
            status: "notStarted",
            component_id: Some(7383),
        },
        QuestStatusInput {
            name: "Lost City",
            status: "complete",
            component_id: Some(7367),
        },
    ]
}

fn default_route_hops() -> Vec<InspectHopInput<'static>> {
    vec![InspectHopInput {
        kind: "door",
        loc_id: 1530,
        loc_name: "Door",
        action: "Open",
        option: 1,
        ticks: 2,
        from_x: 3222,
        from_z: 3218,
        from_level: 0,
        to_x: 3223,
        to_z: 3218,
        to_level: 0,
    }]
}

fn default_team() -> TeamSnapshot {
    TeamSnapshot {
        role: 1,
        leader: Some(1),
        members: ["alice", "bob", "carol", "dave"]
            .into_iter()
            .map(|name| MemberView {
                name: name.to_owned(),
                state: MemberState::Active,
            })
            .collect(),
        signals: vec![
            SignalView {
                kind: "stage".to_owned(),
                owner: Some(1),
                latched: false,
                value: SignalValue::Str("ready".to_owned()),
            },
            SignalView {
                kind: "phase".to_owned(),
                owner: None,
                latched: true,
                value: SignalValue::Str("engage".to_owned()),
            },
        ],
    }
}

const fn stat(index: i32, name: &'static str, level: i32, xp: i32) -> StatInput<'static> {
    StatInput {
        index,
        name,
        xp,
        base: level,
        effective: level,
    }
}

const fn item(id: i32, name: &'static str, count: i32, slot: i32) -> ItemRowInput<'static> {
    ItemRowInput {
        name: Some(name),
        count,
        id,
        ops: &[],
        noted: false,
        cert: -1,
        component_id: -1,
        slot,
    }
}

const fn entity(spec: EntitySpec) -> SceneEntityInput<'static> {
    SceneEntityInput {
        index: spec.index,
        id: spec.id,
        name: Some(spec.name),
        x: spec.x,
        z: spec.z,
        level: 0,
        distance: 2,
        health: spec.health,
        max_health: spec.health,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &[],
        reachable: true,
        reachable_adj: true,
        combat_level: 40,
        target_kind: 0,
        target_index: -1,
        size: 1,
        nx: spec.x,
        nz: spec.z,
        shape: 10,
        angle: 0,
    }
}
