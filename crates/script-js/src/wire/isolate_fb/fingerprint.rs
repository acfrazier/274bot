//! Owned per-slot snapshot fingerprints, compared by value to build delta masks.

use super::*;

/// One packed bank stand as an owned fingerprint row (same fields as
/// [`BankStandInput`], names cloned).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct BankStandFp {
    pub name: String,
    pub x: i32,
    pub z: i32,
    pub level: i32,
    pub kind: String,
    pub op: i32,
    pub choose: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SceneEntityFp {
    pub index: i32,
    pub id: i32,
    pub name: Option<String>,
    pub x: i32,
    pub z: i32,
    pub level: i32,
    pub distance: i32,
    pub health: i32,
    pub max_health: i32,
    pub in_combat: bool,
    pub animating: bool,
    pub animation: i32,
    pub actions: Vec<String>,
    pub reachable: bool,
    pub reachable_adj: bool,
    pub combat_level: i32,
    pub target_kind: i32,
    pub target_index: i32,
    pub size: i32,
    pub nx: i32,
    pub nz: i32,
    pub shape: i32,
    pub angle: i32,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ItemRowFp {
    pub name: Option<String>,
    pub count: i32,
    pub id: i32,
    pub ops: Vec<String>,
    pub noted: bool,
    pub cert: i32,
    pub component_id: i32,
    pub slot: i32,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct WidgetFactFp {
    pub component_id: i32,
    pub root_component_id: i32,
    pub parent_id: i32,
    pub type_: i32,
    pub button_type: i32,
    pub client_code: i32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub hidden: bool,
    pub text: Option<String>,
    pub alternate_text: Option<String>,
    pub button_text: Option<String>,
    pub target_base: Option<String>,
    pub model_type: i32,
    pub model_id: i32,
    pub script_opcode: i32,
    pub script_varp: i32,
    pub script_value: i32,
    pub colour: i32,
    pub inventory_ready: bool,
    pub items: Vec<ItemRowFp>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ProjectionSceneFp {
    pub view: api::snapshot::ProjectionSceneView,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ClientAdapterFactsFp {
    pub attached: bool,
    pub map_build_base: (i32, i32),
    pub server_tile: Option<TileInput>,
    pub hint_tile_level: Option<i32>,
    pub bank_com_id: i32,
    pub chat_continue_component_id: i32,
    pub chat_modal_texts: (i32, Vec<String>),
    pub widgets: Vec<WidgetFactFp>,
    pub player_count: i32,
    pub npc_count: i32,
    pub run_controls: Option<(i32, i32)>,
    pub login_message: String,
    pub menu_entries: Vec<String>,
    pub last_walk_path_local: Vec<(i32, i32)>,
    pub session_generation: u64,
    pub modal_close_generation: u64,
    pub projection_scene: Option<ProjectionSceneFp>,
}

/// One posted puzzle board as an owned fingerprint row. The generation is a
/// member, not a sibling: the board and its session generation are ONE delta
/// family, so a comparison can never move one without the other.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PuzzleBoardFp {
    pub component_id: i32,
    pub size: i32,
    pub items: Vec<ItemRowFp>,
    pub generation: u64,
}

/// One navigator-named gate short as an owned fingerprint row. The name is a
/// member: the display it resolves is part of the posted observation, and a
/// row the host obj table stops naming still re-posts its id and count.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CarryFp {
    pub id: i32,
    pub count: i32,
    pub name: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CombatStyleFp {
    pub mode: i32,
    pub label: String,
    pub component_id: i32,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MakeButtonFp {
    pub qty: i32,
    pub com_id: i32,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MakeProductFp {
    pub object_id: i32,
    pub name: String,
    pub buttons: Vec<MakeButtonFp>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NearestBoothFp {
    pub x: i32,
    pub z: i32,
    pub level: i32,
    pub id: i32,
    pub name: String,
    pub op: String,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct CollisionViewFp {
    pub available: bool,
    pub base_x: i32,
    pub base_z: i32,
    pub level: i32,
    pub width: i32,
    pub height: i32,
    pub flags: Arc<[i32]>,
}

pub(super) fn collision_fp(
    last: Option<&CollisionViewFp>,
    input: Option<CollisionViewInput<'_>>,
) -> CollisionViewFp {
    let Some(input) = input else {
        return last.cloned().unwrap_or_default();
    };
    if let Some(prev) = last {
        if prev.available == input.available
            && prev.base_x == input.base_x
            && prev.base_z == input.base_z
            && prev.level == input.level
            && prev.width == input.width
            && prev.height == input.height
            && prev.flags.as_ref() == input.flags
        {
            return prev.clone();
        }
    }
    CollisionViewFp {
        available: input.available,
        base_x: input.base_x,
        base_z: input.base_z,
        level: input.level,
        width: input.width,
        height: input.height,
        flags: Arc::from(input.flags),
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ReachViewFp {
    pub available: bool,
    pub base_x: i32,
    pub base_z: i32,
    pub level: i32,
    pub width: i32,
    pub height: i32,
    pub walkable: Vec<u32>,
    pub reachable: Vec<u32>,
    pub reachable_adj: Vec<u32>,
    pub exact_rank: Vec<u16>,
    pub adjacent_rank: Vec<u16>,
    pub step: Vec<u8>,
    pub canlight: Vec<u32>,
    pub stamp: u64,
}

fn reach_fp(r: &ReachViewInput<'_>) -> ReachViewFp {
    if r.stamp != 0 {
        return ReachViewFp {
            available: r.available,
            base_x: r.base_x,
            base_z: r.base_z,
            level: r.level,
            width: r.width,
            height: r.height,
            stamp: r.stamp,
            ..ReachViewFp::default()
        };
    }
    ReachViewFp {
        available: r.available,
        base_x: r.base_x,
        base_z: r.base_z,
        level: r.level,
        width: r.width,
        height: r.height,
        walkable: r.walkable.to_vec(),
        reachable: r.reachable.to_vec(),
        reachable_adj: r.reachable_adj.to_vec(),
        exact_rank: r.exact_rank.to_vec(),
        adjacent_rank: r.adjacent_rank.to_vec(),
        step: r.step.to_vec(),
        canlight: r.canlight.to_vec(),
        stamp: 0,
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct ProjectileFingerprintRow {
    spotanim: i32,
    target_player_index: i32,
}

/// Allocation-free fingerprint for the optional bounded projectile page.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct ProjectilePageFingerprint {
    len: usize,
    rows: [ProjectileFingerprintRow; MAX_PROJECTILES_PER_SNAPSHOT],
}

impl ProjectilePageFingerprint {
    pub(super) fn from_input(rows: &[ProjectileView], local_player_slot: i32) -> Self {
        let mut page = Self::default();
        for projectile in local_target_projectiles(rows, local_player_slot) {
            let index = page.len;
            page.rows[index] = ProjectileFingerprintRow {
                spotanim: projectile.spotanim,
                target_player_index: local_player_slot,
            };
            page.len = index + 1;
        }
        page
    }
}

pub(super) fn local_target_projectiles<'a>(
    rows: &'a [ProjectileView],
    local_player_slot: i32,
) -> impl Iterator<Item = &'a ProjectileView> + 'a {
    let local_slot = usize::try_from(local_player_slot).ok();
    rows.iter()
        .filter(move |projectile| {
            local_slot.is_some_and(|slot| {
                projectile
                    .target
                    .is_some_and(|target| target.kind == ActorKind::Player && target.index == slot)
            })
        })
        .take(MAX_PROJECTILES_PER_SNAPSHOT)
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct SeatPageFingerprint {
    live: Vec<SeatLiveFingerprint>,
    results: Vec<(u64, u64, SeatTerminal)>,
    result_values: Vec<(u64, Vec<u8>)>,
    mirror_revokes_consumed: u64,
}

#[derive(Clone, PartialEq, Eq)]
struct SeatLiveFingerprint {
    id: u64,
    parent: u64,
    phase: NativePhase,
    decisions_consumed: u32,
    prompt: Option<SeatPromptFingerprint>,
}

#[derive(Clone, PartialEq, Eq)]
struct SeatPromptFingerprint {
    sequence: u32,
    point: String,
    args: Vec<u8>,
}

impl From<SeatPageInput<'_>> for SeatPageFingerprint {
    fn from(page: SeatPageInput<'_>) -> Self {
        let mut result_values = page
            .result_values()
            .iter()
            .map(|value| (value.id.get(), value.value.to_vec()))
            .collect::<Vec<_>>();
        result_values.sort_unstable_by_key(|(id, _)| *id);
        Self {
            live: page
                .live()
                .iter()
                .zip(page.live_details())
                .map(|(entry, details)| SeatLiveFingerprint {
                    id: entry.id.get(),
                    parent: entry.parent.map_or(0, RequestId::get),
                    phase: details.phase,
                    decisions_consumed: entry.decisions_consumed,
                    prompt: details.prompt.map(|prompt| SeatPromptFingerprint {
                        sequence: prompt.sequence.get(),
                        point: prompt.point.to_string(),
                        args: prompt.args.to_vec(),
                    }),
                })
                .collect(),
            results: page
                .results()
                .iter()
                .map(|result| (result.id.get(), result.seq, result.outcome))
                .collect(),
            result_values,
            mirror_revokes_consumed: page.mirror_revokes_consumed(),
        }
    }
}

/// The per-slot last-post fingerprint: an owned copy of the snapshot
/// fields the host last posted, compared against the next input to build
/// the delta. Content equality (not a hash) is fine — the tables are
/// small and the compare runs once per slot per tick.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SnapshotFingerprint {
    pub here: Option<TileInput>,
    pub ingame: bool,
    pub inv: Vec<ItemRowFp>,
    pub inv_size: i32,
    pub stats: Vec<(i32, String, i32, i32, i32)>,
    pub booths: Vec<TileInput>,
    pub nearest_booth: Option<NearestBoothFp>,
    pub banks: Vec<BankStandFp>,
    pub bank: Vec<ItemRowFp>,
    pub bank_side: Vec<ItemRowFp>,
    pub bank_open: bool,
    pub bank_loaded: bool,
    pub inv_ready: bool,
    pub stats_ready: bool,
    pub bank_side_ready: bool,
    pub bank_generation: u64,
    pub count_dialog_open: bool,
    pub withdraw_x_result_seq: u64,
    pub withdraw_x_result: bool,
    pub hold: bool,
    pub ours: bool,
    pub npcs: Vec<SceneEntityFp>,
    pub bank_op_result_seq: u64,
    pub bank_op_result: bool,
    pub locs: Vec<SceneEntityFp>,
    pub players: Vec<SceneEntityFp>,
    pub ground: Vec<(SceneEntityFp, i32)>,
    pub equipment: Vec<ItemRowFp>,
    pub chat_open: bool,
    pub chat_continue: bool,
    pub chat_text: Option<String>,
    pub chat_options: Vec<(String, i32)>,
    pub side_tab: i32,
    pub varps: Vec<VarpInput>,
    pub combat_styles: Vec<CombatStyleFp>,
    pub run_energy: i32,
    pub run_enabled: bool,
    pub retaliate_enabled: bool,
    pub my_name: Option<String>,
    pub in_combat: bool,
    pub animating: bool,
    pub main_modal_id: i32,
    pub chat_modal_id: i32,
    pub make_products: Vec<MakeProductFp>,
    pub side_tab_ifaces: Vec<SideTabIfaceInput>,
    pub spell_buttons: Vec<CombatStyleFp>,
    pub chat_lines: Vec<(i32, String, i32, Option<String>)>,
    pub bank_note_on: i32,
    pub bank_note_off: i32,
    pub scene_state: i32,
    pub weight: i32,
    pub combat_level: i32,
    pub camera_yaw: i32,
    pub camera_pitch: i32,
    pub teleports_enabled: bool,
    pub self_slot: i32,
    pub trade_offer_open: bool,
    pub trade_confirm_open: bool,
    pub trade_partner: Option<String>,
    pub trade_mine: Vec<ItemRowFp>,
    pub trade_theirs: Vec<ItemRowFp>,
    pub trade_side: Vec<ItemRowFp>,
    pub trade_accept_id: i32,
    pub trade_decline_id: i32,
    pub shop_open: bool,
    pub shop_stock: Vec<ItemRowFp>,
    pub shop_player: Option<Vec<ItemRowFp>>,
    pub main_make: Option<Vec<ItemRowFp>>,
    pub reach: ReachViewFp,
    pub attacked_by_player: bool,
    pub self_target_kind: i32,
    pub self_target_index: i32,
    pub widgets: Vec<(i32, String, i32)>,
    pub self_chat: Option<String>,
    pub hint_tile: Option<(i32, i32)>,
    pub retaliate_controls: Option<(i32, i32)>,
    /// `(name, status, component_id)` per posted row. The id is part of the
    /// comparison: a name/status match after a quiet interface rebuild
    /// would keep a row whose click target is stale or gone.
    pub quest_statuses: Option<Vec<(String, String, Option<i32>)>>,
    /// `(root, texts)` — the whole pair or nothing. A missing pair is not
    /// a closed modal, so the comparison cannot tear lines off the root.
    pub main_modal_texts: Option<(i32, Vec<String>)>,
    /// One complete host-captured projection of synchronous ClientAdapter reads.
    pub client_adapter: Option<ClientAdapterFactsFp>,
    /// The whole board observation (identity, size, rows, generation) or
    /// nothing — one family, so a delta cannot post one half.
    pub puzzle_board: Option<PuzzleBoardFp>,
    pub npc_boxes: Option<Vec<NpcBoxInput>>,
    /// `(spotanim, target player slot)` — only policy-relevant projectile facts.
    pub projectiles: Option<ProjectilePageFingerprint>,
    pub bank_approaches: Option<Vec<BankApproachInput>>,
    pub user_move_intent_seq: u64,

    pub walk_outcome_seq: u64,
    pub walk_outcome_generation: u64,
    pub walk_outcome_failed: bool,
    pub walk_outcome_x: i32,
    pub walk_outcome_z: i32,
    pub walk_outcome_level: i32,
    pub walk_outcome_radius: i32,
    pub walk_outcome_allow_teleports: bool,
    pub walk_outcome_request_id: u64,
    pub walk_outcome_blocked: bool,
    pub walk_outcome_no_path: bool,
    pub walk_remaining_request_id: u64,
    pub walk_remaining: u64,
    /// One immutable crossing per (request, Open-send tick) in a login.
    pub(super) door_crossing: Option<(u64, u64)>,
    pub walk_outcome_cancel_reason: WalkCancelReason,
    /// The walk outcome's named shorts. Part of that family: a list that moved
    /// without a scalar moving still re-posts the family, so a clear is never
    /// left to a stale keep.
    pub walk_missing_carry: Vec<CarryFp>,
    pub route_inspect: RouteInspectFp,
    pub collision: CollisionViewFp,
    pub bank_selection: BankSelectionInput,
    pub self_anim: Option<i32>,
    pub local_player_motion: u8,
    /// The current page identity; only a new `(token, kind)` is posted.
    pub api_progress: Option<(u64, u8)>,
    pub bank_snapshot_generation: Option<i64>,
    pub chat_page_fingerprint: u64,
    pub local_attack_marks: u64,
    pub side_modal_id: Option<i32>,
    pub(super) seat_page: Option<SeatPageFingerprint>,
    pub taking_damage: Option<bool>,
    /// Current guardian-owned or handled event; an empty string clears it.
    pub guardian_active_event: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct RouteInspectFp {
    pub latest: RouteInspectTerminalFp,
    pub prev: RouteInspectTerminalFp,
    pub running_id: u64,
    pub pending_id: u64,
    pub accepted_id: u64,
    pub replaced_id: u64,
    pub replaced_prev_id: u64,
    pub refused_id: u64,
    pub refused_id_2: u64,
    pub refused_id_3: u64,
    pub unobserved: u64,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct RouteInspectTerminalFp {
    pub seq: u64,
    pub generation: u64,
    pub request_id: u64,
    pub ok: bool,
    pub reason: String,
    pub bank_planned: bool,
    pub ticks_bits: u64,
    pub terminal: Option<(i32, i32, i32)>,
    pub hops: Vec<InspectHopFp>,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct InspectHopFp {
    pub kind: String,
    pub loc_id: i32,
    pub loc_name: String,
    pub action: String,
    pub option: i32,
    pub from_x: i32,
    pub from_z: i32,
    pub from_level: i32,
    pub to_x: i32,
    pub to_z: i32,
    pub to_level: i32,
    pub ticks: i32,
}

impl SnapshotFingerprint {
    /// Own the input's field values (names cloned) for later comparison.
    pub fn from_input(input: &SnapshotInput<'_>) -> SnapshotFingerprint {
        Self::from_input_with_native(input, NativeFactsInput::default())
    }

    pub fn from_input_with_native(
        input: &SnapshotInput<'_>,
        native: NativeFactsInput<'_>,
    ) -> SnapshotFingerprint {
        fn item_row_fp(r: &ItemRowInput<'_>) -> ItemRowFp {
            ItemRowFp {
                name: r.name.map(str::to_string),
                count: r.count,
                id: r.id,
                ops: r.ops.iter().map(|a| a.to_string()).collect(),
                noted: r.noted,
                cert: r.cert,
                component_id: r.component_id,
                slot: r.slot,
            }
        }
        fn entity_fp(e: &SceneEntityInput<'_>) -> SceneEntityFp {
            SceneEntityFp {
                index: e.index,
                id: e.id,
                name: e.name.map(str::to_string),
                x: e.x,
                z: e.z,
                level: e.level,
                distance: e.distance,
                health: e.health,
                max_health: e.max_health,
                in_combat: e.in_combat,
                animating: e.animating,
                animation: e.animation,
                actions: e.actions.iter().map(|a| a.to_string()).collect(),
                reachable: e.reachable,
                reachable_adj: e.reachable_adj,
                combat_level: e.combat_level,
                target_kind: e.target_kind,
                target_index: e.target_index,
                size: e.size,
                nx: e.nx,
                nz: e.nz,
                shape: e.shape,
                angle: e.angle,
            }
        }
        SnapshotFingerprint {
            here: input.here,
            ingame: input.ingame,
            inv: input.inv.iter().map(item_row_fp).collect(),
            inv_size: input.inv_size,
            stats: input
                .stats
                .iter()
                .map(|s| (s.index, s.name.to_string(), s.xp, s.base, s.effective))
                .collect(),
            booths: input.booths.to_vec(),
            nearest_booth: input.nearest_booth.as_ref().map(|b| NearestBoothFp {
                x: b.x,
                z: b.z,
                level: b.level,
                id: b.id,
                name: b.name.to_string(),
                op: b.op.to_string(),
            }),
            banks: input
                .banks
                .iter()
                .map(|b| BankStandFp {
                    name: b.name.to_string(),
                    x: b.x,
                    z: b.z,
                    level: b.level,
                    kind: b.kind.to_string(),
                    op: b.op,
                    choose: b.choose.map(str::to_string),
                })
                .collect(),
            bank: input.bank.iter().map(item_row_fp).collect(),
            bank_side: input.bank_side.iter().map(item_row_fp).collect(),
            bank_open: input.bank_open,
            bank_loaded: input.bank_loaded,
            inv_ready: native.inv_ready,
            stats_ready: native.stats_ready,
            bank_side_ready: native.bank_side_ready,
            bank_generation: input.bank_generation,
            count_dialog_open: input.count_dialog_open,
            withdraw_x_result_seq: input.withdraw_x_result_seq,
            withdraw_x_result: input.withdraw_x_result,
            bank_op_result_seq: input.bank_op_result_seq,
            bank_op_result: input.bank_op_result,
            hold: input.hold,
            ours: input.ours,
            npcs: input.npcs.iter().map(entity_fp).collect(),
            locs: input.locs.iter().map(entity_fp).collect(),
            players: input.players.iter().map(entity_fp).collect(),
            ground: input
                .ground
                .iter()
                .map(|item| (entity_fp(&item.entity), item.count))
                .collect(),
            equipment: input.equipment.iter().map(item_row_fp).collect(),
            chat_open: input.chat_open,
            chat_continue: input.chat_continue,
            chat_text: input.chat_text.map(str::to_string),
            chat_options: input
                .chat_options
                .iter()
                .map(|o| (o.text.to_string(), o.com_id))
                .collect(),
            side_tab: input.side_tab,
            varps: input.varps.to_vec(),
            combat_styles: input
                .combat_styles
                .iter()
                .map(|c| CombatStyleFp {
                    mode: c.mode,
                    label: c.label.to_string(),
                    component_id: c.component_id,
                })
                .collect(),
            run_energy: input.run_energy,
            run_enabled: input.run_enabled,
            retaliate_enabled: input.retaliate_enabled,
            my_name: input.my_name.map(str::to_string),
            in_combat: input.in_combat,
            animating: input.animating,
            main_modal_id: input.main_modal_id,
            chat_modal_id: input.chat_modal_id,
            make_products: input
                .make_products
                .iter()
                .map(|p| MakeProductFp {
                    object_id: p.object_id,
                    name: p.name.to_string(),
                    buttons: p
                        .buttons
                        .iter()
                        .map(|b| MakeButtonFp {
                            qty: b.qty,
                            com_id: b.com_id,
                        })
                        .collect(),
                })
                .collect(),
            side_tab_ifaces: input.side_tab_ifaces.to_vec(),
            spell_buttons: input
                .spell_buttons
                .iter()
                .map(|c| CombatStyleFp {
                    mode: c.mode,
                    label: c.label.to_string(),
                    component_id: c.component_id,
                })
                .collect(),
            chat_lines: input
                .chat_lines
                .iter()
                .map(|l| {
                    (
                        l.seq,
                        l.text.to_string(),
                        l.type_,
                        l.username.map(str::to_string),
                    )
                })
                .collect(),
            bank_note_on: input.bank_note_on,
            bank_note_off: input.bank_note_off,
            scene_state: input.scene_state,
            weight: input.weight,
            combat_level: input.combat_level,
            camera_yaw: input.camera_yaw,
            camera_pitch: input.camera_pitch,
            teleports_enabled: input.teleports_enabled,
            self_slot: input.self_slot,
            trade_offer_open: input.trade_offer_open,
            trade_confirm_open: input.trade_confirm_open,
            trade_partner: input.trade_partner.map(str::to_string),
            trade_mine: input.trade_mine.iter().map(item_row_fp).collect(),
            trade_theirs: input.trade_theirs.iter().map(item_row_fp).collect(),
            trade_side: input.trade_side.iter().map(item_row_fp).collect(),
            trade_accept_id: input.trade_accept_id,
            trade_decline_id: input.trade_decline_id,
            shop_open: input.shop_open,
            shop_stock: input.shop_stock.iter().map(item_row_fp).collect(),
            shop_player: native
                .shop_player
                .map(|rows| rows.iter().map(item_row_fp).collect()),
            main_make: native
                .main_make
                .map(|rows| rows.iter().map(item_row_fp).collect()),
            reach: reach_fp(&input.reach),
            attacked_by_player: input.attacked_by_player,
            self_target_kind: input.self_target_kind,
            self_target_index: input.self_target_index,
            widgets: input
                .widgets
                .iter()
                .map(|w| (w.component_id, w.text.to_string(), w.item_count))
                .collect(),
            self_chat: native.self_chat.map(str::to_string),
            hint_tile: native.hint_tile,
            retaliate_controls: native.retaliate_controls,
            quest_statuses: native.quest_statuses.map(|rows| {
                rows.iter()
                    .map(|q| (q.name.to_string(), q.status.to_string(), q.component_id))
                    .collect()
            }),
            main_modal_texts: native
                .main_modal_texts
                .map(|pair| (pair.root, pair.texts.to_vec())),
            client_adapter: native.client_adapter.map(|facts| ClientAdapterFactsFp {
                attached: facts.attached,
                map_build_base: facts.map_build_base,
                server_tile: facts.server_tile,
                hint_tile_level: facts.hint_tile_level,
                bank_com_id: facts.bank_com_id,
                chat_continue_component_id: facts.chat_continue_component_id,
                chat_modal_texts: (
                    facts.chat_modal_texts.root,
                    facts.chat_modal_texts.texts.to_vec(),
                ),
                widgets: facts
                    .widget_facts
                    .iter()
                    .map(|w| WidgetFactFp {
                        component_id: w.component_id,
                        root_component_id: w.root_component_id,
                        parent_id: w.parent_id,
                        type_: w.type_,
                        button_type: w.button_type,
                        client_code: w.client_code,
                        x: w.x,
                        y: w.y,
                        width: w.width,
                        height: w.height,
                        hidden: w.hidden,
                        text: w.text.map(str::to_string),
                        alternate_text: w.alternate_text.map(str::to_string),
                        button_text: w.button_text.map(str::to_string),
                        target_base: w.target_base.map(str::to_string),
                        model_type: w.model_type,
                        model_id: w.model_id,
                        script_opcode: w.script_opcode,
                        script_varp: w.script_varp,
                        script_value: w.script_value,
                        colour: w.colour,
                        inventory_ready: w.inventory_ready,
                        items: w.items.iter().map(item_row_fp).collect(),
                    })
                    .collect(),
                player_count: facts.player_count,
                npc_count: facts.npc_count,
                run_controls: facts.run_controls,
                login_message: facts.login_message.to_string(),
                menu_entries: facts
                    .menu_entries
                    .iter()
                    .map(|entry| entry.to_string())
                    .collect(),
                last_walk_path_local: facts.last_walk_path_local.to_vec(),
                session_generation: facts.session_generation,
                modal_close_generation: facts.modal_close_generation,
                projection_scene: facts.projection_scene.map(|projection| ProjectionSceneFp {
                    view: (*projection.view).clone(),
                }),
            }),
            puzzle_board: native.puzzle_board.map(|board| PuzzleBoardFp {
                component_id: board.component_id,
                size: board.size,
                items: board.items.iter().map(item_row_fp).collect(),
                generation: board.generation,
            }),
            npc_boxes: native.npc_boxes.map(<[NpcBoxInput]>::to_vec),
            projectiles: native
                .projectiles
                .map(|rows| ProjectilePageFingerprint::from_input(rows, input.self_slot)),
            bank_approaches: native.bank_approaches.map(<[BankApproachInput]>::to_vec),
            user_move_intent_seq: input.user_move_intent_seq,
            walk_outcome_seq: native.walk_outcome_seq,
            walk_outcome_generation: native.walk_outcome_generation,
            walk_outcome_failed: native.walk_outcome_failed,
            walk_outcome_x: native.walk_outcome_x,
            walk_outcome_z: native.walk_outcome_z,
            walk_outcome_level: native.walk_outcome_level,
            walk_outcome_radius: native.walk_outcome_radius,
            walk_outcome_allow_teleports: native.walk_outcome_allow_teleports,
            walk_outcome_request_id: native.walk_outcome_request_id,
            walk_outcome_blocked: native.walk_outcome_blocked,
            walk_outcome_no_path: native.walk_outcome_no_path,
            walk_remaining_request_id: native.walk_remaining_request_id,
            walk_remaining: native.walk_remaining,
            door_crossing: native
                .door_crossing
                .map(|row| (row.request_id, row.open_sent)),
            walk_outcome_cancel_reason: input.walk_outcome_cancel_reason.into(),
            walk_missing_carry: native
                .walk_missing_carry
                .iter()
                .map(|row| CarryFp {
                    id: row.id,
                    count: row.count,
                    name: row.name.map(str::to_string),
                })
                .collect(),
            route_inspect: route_inspect_fp(&native.route_inspect),
            collision: collision_fp(None, native.collision),
            bank_selection: native.bank_selection,
            self_anim: native.self_anim,
            local_player_motion: local_player_motion_code(native.local_player_moving),
            bank_snapshot_generation: native.bank_snapshot_generation,
            api_progress: native.api_progress.map(|page| (page.token(), page.kind())),
            chat_page_fingerprint: native.chat_page_fingerprint,
            local_attack_marks: native.local_attack_marks,
            side_modal_id: native.side_modal_id,
            seat_page: native.seat_page.map(SeatPageFingerprint::from),
            taking_damage: native.taking_damage,
            guardian_active_event: native.guardian_active_event.map(str::to_string),
        }
    }
}

fn inspect_hop_fp(h: &InspectHopInput<'_>) -> InspectHopFp {
    InspectHopFp {
        kind: h.kind.to_string(),
        loc_id: h.loc_id,
        loc_name: h.loc_name.to_string(),
        action: h.action.to_string(),
        option: h.option,
        from_x: h.from_x,
        from_z: h.from_z,
        from_level: h.from_level,
        to_x: h.to_x,
        to_z: h.to_z,
        to_level: h.to_level,
        ticks: h.ticks,
    }
}

fn route_inspect_terminal_fp(t: &RouteInspectTerminalInput<'_>) -> RouteInspectTerminalFp {
    RouteInspectTerminalFp {
        seq: t.seq,
        generation: t.generation,
        request_id: t.request_id,
        ok: t.ok,
        reason: t.reason.unwrap_or("").to_string(),
        bank_planned: t.bank_planned,
        ticks_bits: t.ticks.to_bits(),
        terminal: t.terminal.map(|tile| (tile.x, tile.z, tile.level)),
        hops: t.hops.iter().map(inspect_hop_fp).collect(),
    }
}

fn route_inspect_fp(facts: &RouteInspectFactsInput<'_>) -> RouteInspectFp {
    RouteInspectFp {
        latest: route_inspect_terminal_fp(&facts.latest),
        prev: route_inspect_terminal_fp(&facts.prev),
        running_id: facts.running_id,
        pending_id: facts.pending_id,
        accepted_id: facts.accepted_id,
        replaced_id: facts.replaced_id,
        replaced_prev_id: facts.replaced_prev_id,
        refused_id: facts.refused_id,
        refused_id_2: facts.refused_id_2,
        refused_id_3: facts.refused_id_3,
        unobserved: facts.unobserved,
    }
}
