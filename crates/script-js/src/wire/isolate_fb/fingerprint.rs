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

pub(super) fn reach_fp(r: &ReachViewInput<'_>) -> ReachViewFp {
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

fn projectile_targets_local(projectile: &ProjectileView, slot: usize) -> bool {
    projectile
        .target
        .is_some_and(|target| target.kind == ActorKind::Player && target.index == slot)
}

pub(super) fn local_target_projectiles<'a>(
    rows: &'a [ProjectileView],
    local_player_slot: i32,
) -> impl Iterator<Item = &'a ProjectileView> + 'a {
    let local_slot = usize::try_from(local_player_slot).ok();
    rows.iter()
        .filter(move |projectile| match local_slot {
            Some(slot) => projectile_targets_local(projectile, slot),
            None => false,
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
            live: seat_live_fingerprints(&page),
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

fn seat_live_fingerprints(page: &SeatPageInput<'_>) -> Vec<SeatLiveFingerprint> {
    page.live()
        .iter()
        .zip(page.live_details())
        .map(|(entry, details)| SeatLiveFingerprint {
            id: entry.id.get(),
            parent: entry.parent.map_or(0, RequestId::get),
            phase: details.phase,
            decisions_consumed: entry.decisions_consumed,
            prompt: details.prompt.map(seat_prompt_fingerprint),
        })
        .collect()
}

fn seat_prompt_fingerprint(prompt: SeatPromptInput<'_>) -> SeatPromptFingerprint {
    SeatPromptFingerprint {
        sequence: prompt.sequence.get(),
        point: prompt.point.to_string(),
        args: prompt.args.to_vec(),
    }
}
