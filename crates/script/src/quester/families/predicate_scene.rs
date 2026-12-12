//! Predicates over the scene: nearby tiles, NPCs, locs, ground items, floors, areas and interface state.

use super::common::{
    resolve_loc, resolve_npc, resolve_obj, truth, validate_tile_coordinates, NoArgs,
};
use super::predicates::NotPlan;
use super::reach;
use crate::quester::compile::{CompileContext, CompileError, PredicateContext, PredicatePlan};
use api::selected::Truth;
use api::WorldTile;
use serde::Deserialize;
use std::sync::Arc;

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct NearArg {
    /// Observed target tile as x, z, level.
    pub(super) tile: [i32; 3],
    /// Maximum distance in tiles.
    pub(super) radius: i32,
}

pub(super) fn compile_near(
    arg: NearArg,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    validate_tile_coordinates(arg.tile)?;
    Ok(Arc::new(Near {
        tile: WorldTile {
            x: arg.tile[0],
            z: arg.tile[1],
            level: arg.tile[2],
        },
        radius: arg.radius,
    }))
}

pub(super) struct Near {
    pub(super) tile: WorldTile,
    pub(super) radius: i32,
}

impl PredicatePlan for Near {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().local_player() {
            None => Truth::Unknown,
            Some(player) => truth(reach::within(
                player.value.player.network,
                self.tile,
                self.radius,
            )),
        }
    }
}

pub(super) fn compile_in_combat(
    _args: NoArgs,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(InCombat))
}

pub(super) struct InCombat;
impl PredicatePlan for InCombat {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().in_combat() {
            None => Truth::Unknown,
            Some(obs) => truth(obs.value.in_combat),
        }
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct NpcArg {
    /// Symbolic NPC config name.
    pub(super) npc: String,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct NpcNearArg {
    /// Symbolic NPC config name.
    pub(super) npc: String,
    /// Inclusive Chebyshev radius from the player, on the same level.
    #[cfg_attr(feature = "path-schema", schemars(range(min = 0)))]
    pub(super) radius: i32,
}

pub(super) fn compile_npc_near(
    arg: NpcNearArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    if arg.radius < 0 {
        return Err(CompileError::code("invalid-args"));
    }
    Ok(Arc::new(NpcPresent {
        id: resolve_npc(cx, &arg.npc)?,
        radius: Some(arg.radius),
    }))
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct LocArg {
    /// Symbolic location config name.
    pub(super) loc: String,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct GroundArg {
    /// Symbolic ground-item object config name.
    pub(super) obj: String,
    /// Maximum distance in tiles; omitted uses 12.
    #[serde(default)]
    pub(super) radius: Option<i32>,
    /// Require the selected ground item at this exact world tile.
    #[serde(default)]
    pub(super) at: Option<[i32; 3]>,
}

pub(super) fn compile_npc_present(
    arg: NpcArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(NpcPresent {
        id: resolve_npc(cx, &arg.npc)?,
        radius: None,
    }))
}

pub(super) struct NpcPresent {
    pub(super) id: i32,
    pub(super) radius: Option<i32>,
}

impl PredicatePlan for NpcPresent {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        let here = match self.radius {
            Some(_) => match cx.cx.snapshot().local_player() {
                Some(player) => Some(player.value.player.network),
                None => return Truth::Unknown,
            },
            None => None,
        };
        match cx.cx.snapshot().npcs() {
            None => Truth::Unknown,
            Some(npcs) => truth(npcs.value.iter().any(|npc| {
                npc.r#type == Some(self.id as usize)
                    && match (here, self.radius) {
                        (Some(here), Some(radius)) => reach::within(here, npc.network, radius),
                        _ => true,
                    }
            })),
        }
    }
}

pub(super) fn compile_npc_absent(
    arg: NpcArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(NotPlan {
        inner: Arc::new(NpcPresent {
            id: resolve_npc(cx, &arg.npc)?,
            radius: None,
        }),
    }))
}

pub(super) fn compile_loc_present(
    arg: LocArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    let id = resolve_loc(cx, &arg.loc)?;
    Ok(Arc::new(LocPresent { id }))
}

pub(super) struct LocPresent {
    pub(super) id: i32,
}

impl PredicatePlan for LocPresent {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().locs() {
            None => Truth::Unknown,
            Some(locs) => truth(locs.value.iter().any(|loc| loc.id == self.id)),
        }
    }
}

pub(super) fn compile_ground_item_near(
    arg: GroundArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    let at = arg
        .at
        .map(|tile| {
            validate_tile_coordinates(tile)?;
            Ok(WorldTile {
                x: tile[0],
                z: tile[1],
                level: tile[2],
            })
        })
        .transpose()?;
    Ok(Arc::new(GroundNear {
        id: resolve_obj(cx, &arg.obj)?,
        radius: arg.radius.unwrap_or(12),
        at,
    }))
}

pub(super) struct GroundNear {
    pub(super) id: i32,
    pub(super) radius: i32,
    pub(super) at: Option<WorldTile>,
}

impl PredicatePlan for GroundNear {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().ground_items() {
            None => Truth::Unknown,
            Some(items) => truth(items.value.iter().any(|item| {
                item.def.id == self.id && item.distance <= self.radius && self.at_tile(item.tile)
            })),
        }
    }
}

impl GroundNear {
    /// Whether a ground item on `tile` meets the authored exact-tile requirement, if one is set.
    fn at_tile(&self, tile: WorldTile) -> bool {
        self.at.is_none_or(|at| at == tile)
    }
}

pub(super) fn compile_modal_open(
    _args: NoArgs,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(ModalOpen))
}

pub(super) struct ModalOpen;
impl PredicatePlan for ModalOpen {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().main_modal() {
            None => Truth::Unknown,
            Some(modal) => truth(modal.value.root >= 0),
        }
    }
}

pub(super) fn compile_chat_page_open(
    _args: NoArgs,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(ChatPageOpen))
}

/// A chat-box dialogue page is open (`chat_modal` root `>= 0`). `modal_open` reads only the main
/// modal, so content that speaks through `~chatnpc`/`~chatnpcnoturn` needs this to be seen.
pub(super) struct ChatPageOpen;
impl PredicatePlan for ChatPageOpen {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().chat_modal() {
            None => Truth::Unknown,
            Some(chat) => truth(chat.value.root >= 0),
        }
    }
}

pub(super) fn compile_members_world(
    _args: NoArgs,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(MembersWorld))
}

/// Members-world fact from the host profile: Unknown when none is bound; the account's own flag
/// does not decide it.
pub(super) struct MembersWorld;
impl PredicatePlan for MembersWorld {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        cx.cx.snapshot().world_members()
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct LevelArg {
    /// Skill or floor level to test.
    pub(super) level: i32,
}

pub(super) fn compile_on_level(
    arg: LevelArg,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(OnLevel { level: arg.level }))
}

pub(super) struct OnLevel {
    pub(super) level: i32,
}

impl PredicatePlan for OnLevel {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().local_player() {
            None => Truth::Unknown,
            Some(player) => truth(player.value.player.network.level == self.level),
        }
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct AreaArg {
    /// Named Path area whose boxes are tested.
    pub(super) area: String,
}

pub(super) fn compile_in_area(
    arg: AreaArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    let boxes = cx
        .areas
        .get(&arg.area)
        .cloned()
        .ok_or_else(|| CompileError::code("unresolved-area"))?;
    Ok(Arc::new(InArea { boxes }))
}

pub(super) struct InArea {
    pub(super) boxes: Vec<[i32; 5]>,
}

impl PredicatePlan for InArea {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().local_player() {
            None => Truth::Unknown,
            Some(player) => truth(
                self.boxes
                    .iter()
                    .any(|b| crate::quester::path::box_contains(*b, player.value.player.network)),
            ),
        }
    }
}
