//! Lost-tool recovery: the pre-event tool/ground baseline, the loss-onset
/// evidence, the bounded content-window search for the dropped head, the
/// reattach (Remove the worn handle, then use the head on it) and the refit
/// rejection watch. One recovery per handle observation; failure latches
/// `Guardian::tool_stalled` instead of holding forever.
use super::*;

/// The lost-tool ground-search radius (`LOST_TOOL_RADIUS`): content-eligible
/// landing tiles only.
const LOST_TOOL_RADIUS: i32 = 7;
/// The scripts pass `lootdrop_duration = 200` to `obj_add`; each `Obj.turn`
/// decrements its lifecycle.
const LOST_TOOL_GROUND_LIFETIME_TICKS: u32 = 200;
/// A lost-tool recovery's fields: kind flag, event tick, expected head, the
/// two origin tiles and the tracked target.
type ToolRecoveryFields = (
    bool,
    u32,
    Option<i32>,
    [Option<(i32, i32, i32)>; 2],
    Option<LostToolTarget>,
);
/// The recovery fields without the kind flag.
type RecoveryTargetFields = (
    u32,
    Option<i32>,
    [Option<(i32, i32, i32)>; 2],
    Option<LostToolTarget>,
);

/// One lost-tool recovery in flight: the content window and target, the
/// worn-handle evidence for the re-wield, and the refit's result token. It
/// lives in the active event; the stall latch that outlives it is
/// `Guardian::tool_stalled`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LostToolRun {
    pub(crate) recovery: Option<LostToolRecovery>,
    /// The handle was worn, so the reattached tool is re-wielded.
    pub(crate) was_worn: bool,
    /// The handle's base tool name (the handle name minus the "handle"
    /// suffix), the re-wield target after reattach.
    pub(crate) handle_base: Option<String>,
    /// The chat sequence before the most recent sent refit use: only a
    /// rejection after it is this refit's result.
    pub(crate) refit_after_sequence: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LostToolItem {
    pub(crate) id: i32,
    pub(crate) count: i32,
    pub(crate) kind: bool,
    pub(crate) head_id: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LostToolGroundHead {
    pub(crate) id: i32,
    pub(crate) tile: (i32, i32, i32),
    pub(crate) count: i32,
    pub(crate) kind: bool,
}

#[derive(Debug, Default)]
pub(crate) struct LostToolBaseline {
    pub(crate) tick: Option<u32>,
    pub(crate) tile: Option<(i32, i32, i32)>,
    pub(crate) tools: Vec<LostToolItem>,
    pub(crate) ground_heads: Vec<LostToolGroundHead>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LostToolOnset {
    pub(crate) tick: u32,
    pub(crate) kind: bool,
    pub(crate) pre_event_tile: Option<(i32, i32, i32)>,
    pub(crate) observed_tile: Option<(i32, i32, i32)>,
    pub(crate) expected_head_id: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LostToolTarget {
    pub(crate) id: i32,
    pub(crate) tile: (i32, i32, i32),
    pub(crate) spawn_tick: u32,
    pub(crate) missing_since_tick: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LostToolRecovery {
    pub(crate) event_tick: u32,
    pub(crate) kind: bool,
    pub(crate) expected_head_id: Option<i32>,
    pub(crate) origin_tiles: [Option<(i32, i32, i32)>; 2],
    pub(crate) target: Option<LostToolTarget>,
}

/// The target-tracking phase outcome: stop the step, or continue carrying the
/// ground head (if any) the send needs.
enum TrackResult<'a> {
    Stop,
    Continue(Option<&'a api::snapshot::GroundItemView>),
}

/// The items the final send reads: the handle (held or worn), the head in the
/// pack and the head on the ground.
struct ToolSend<'a> {
    handle: &'a api::snapshot::ItemView,
    handle_worn: Option<&'a api::snapshot::ItemView>,
    head_inv: Option<&'a api::snapshot::ItemView>,
    head_ground: Option<&'a api::snapshot::GroundItemView>,
}

/// The held or worn tool handle and its part kind.
fn tool_handles(
    snap: &GameSnapshot,
) -> Option<(
    &api::snapshot::ItemView,
    Option<&api::snapshot::ItemView>,
    bool,
)> {
    let handle_inv = snap
        .inventory()
        .iter()
        .find(|i| is_tool_handle(i.def.name.as_deref()));
    let handle_worn = snap
        .equipment()
        .iter()
        .find(|i| is_tool_handle(i.def.name.as_deref()));
    let handle = handle_inv.or(handle_worn)?;
    let kind = tool_part(handle.def.name.as_deref(), "handle")?;
    Some((handle, handle_worn, kind))
}

fn item_in_pack(snap: &GameSnapshot, id: i32) -> Option<&api::snapshot::ItemView> {
    snap.inventory()
        .iter()
        .find(|item| item.count > 0 && item.def.id == id)
}

fn expected_head_in_pack(snap: &GameSnapshot, id: Option<i32>) -> bool {
    id.is_some_and(|id| item_in_pack(snap, id).is_some())
}

fn head_id_mismatch(expected_head_id: Option<i32>, ground_id: i32) -> bool {
    expected_head_id.is_some_and(|id| id != ground_id)
}

impl Guardian {
    pub(super) fn tool_run(&self) -> Option<&LostToolRun> {
        match self.family() {
            Family::LostTool(run) => Some(run),
            _ => None,
        }
    }

    pub(super) fn tool_run_mut(&mut self) -> &mut LostToolRun {
        let family = &mut self.active_mut().family;
        if !matches!(family, Family::LostTool(_)) {
            *family = Family::LostTool(LostToolRun::default());
        }
        let Family::LostTool(run) = family else {
            unreachable!("the family was just made a lost-tool run")
        };
        run
    }

    pub(super) fn tool_recovery(&self) -> Option<&LostToolRecovery> {
        self.tool_run().and_then(|run| run.recovery.as_ref())
    }

    fn tool_recovery_fields(&self) -> Option<ToolRecoveryFields> {
        self.tool_recovery().map(|r| {
            (
                r.kind,
                r.event_tick,
                r.expected_head_id,
                r.origin_tiles,
                r.target,
            )
        })
    }

    /// The recovery begins now: pin the content window to the loss onset (or
    /// this tick) and the origin tiles to the onset's candidates.
    pub(super) fn begin_lost_tool(&mut self, snap: &GameSnapshot) {
        let handle = snap
            .inventory()
            .iter()
            .chain(snap.equipment().iter())
            .find(|item| is_tool_handle(item.def.name.as_deref()));
        let Some(kind) = handle.and_then(|item| tool_part(item.def.name.as_deref(), "handle"))
        else {
            self.tool_run_mut().recovery = None;
            return;
        };
        let tick = snap.tick();
        let onset = self.tool_onset.filter(|onset| onset.kind == kind);
        let event_tick = onset.map_or(tick, |onset| onset.tick);
        let (expected_head_id, baseline_at_onset) = self.resolve_expected_head(snap, onset, kind);
        let origin_tiles = onset.map_or([self.tool_baseline.tile, snap.tile()], |onset| {
            [onset.pre_event_tile, onset.observed_tile]
        });
        if !baseline_at_onset {
            self.tool_baseline.tools.clear();
        }
        self.tool_onset = None;
        self.tool_run_mut().recovery = Some(LostToolRecovery {
            event_tick,
            kind,
            expected_head_id,
            origin_tiles,
            target: None,
        });
    }

    fn resolve_expected_head(
        &self,
        snap: &GameSnapshot,
        onset: Option<LostToolOnset>,
        kind: bool,
    ) -> (Option<i32>, bool) {
        let event_tick = onset.map_or(snap.tick(), |onset| onset.tick);
        let baseline_at_onset = self
            .tool_baseline
            .tick
            .is_some_and(|previous| previous.wrapping_add(1) == event_tick);
        let mut expected = onset.and_then(|onset| onset.expected_head_id);
        if expected.is_none() && (baseline_at_onset || onset.is_some()) {
            expected = self.removed_lost_tool_head(snap, kind);
        }
        (expected, baseline_at_onset)
    }

    /// The recovery in flight now aims at `target`.
    pub(super) fn set_tool_target(&mut self, target: LostToolTarget) {
        if let Some(recovery) = self.tool_run_mut().recovery.as_mut() {
            recovery.target = Some(target);
        }
    }

    /// Ordinary woodcutting and mining also send this text. A removed tool or
    /// handle must confirm loss.
    pub(super) fn observe_lost_tool_onset(&mut self, snap: &GameSnapshot) {
        if self.tool_onset.is_some() {
            return;
        }
        let removed = self.removed_lost_tool_item(snap);
        let handle_kind = snap
            .inventory()
            .iter()
            .chain(snap.equipment().iter())
            .find_map(|item| tool_part(item.def.name.as_deref(), "handle"));
        let Some(kind) = removed.map(|(kind, _)| kind).or(handle_kind) else {
            return;
        };
        self.tool_onset = Some(LostToolOnset {
            tick: snap.tick(),
            kind,
            pre_event_tile: self.tool_baseline.tile,
            observed_tile: snap.tile(),
            expected_head_id: removed
                .filter(|(removed_kind, _)| *removed_kind == kind)
                .and_then(|(_, head_id)| head_id),
        });
    }

    fn removed_lost_tool_item(&self, snap: &GameSnapshot) -> Option<(bool, Option<i32>)> {
        let mut removed = None;
        for tool in &self.tool_baseline.tools {
            let current_count = snap
                .inventory()
                .iter()
                .chain(snap.equipment().iter())
                .filter(|item| item.def.id == tool.id)
                .map(|item| item.count)
                .fold(0, i32::saturating_add);
            if tool.count > current_count {
                if removed.is_some() {
                    return None;
                }
                removed = Some((tool.kind, tool.head_id));
            }
        }
        removed
    }

    fn removed_lost_tool_head(&self, snap: &GameSnapshot, kind: bool) -> Option<i32> {
        self.removed_lost_tool_item(snap)
            .filter(|(removed_kind, _)| *removed_kind == kind)
            .and_then(|(_, head_id)| head_id)
    }

    pub(super) fn observe_lost_tool_baseline(
        &mut self,
        snap: &GameSnapshot,
        game_data: Option<&SelectedGameData>,
    ) {
        let baseline = &mut self.tool_baseline;
        baseline.tick = Some(snap.tick());
        baseline.tile = snap.tile();
        if let Some(game_data) = game_data {
            for tool in &mut baseline.tools {
                tool.count = 0;
            }
            for item in snap.inventory().iter().chain(snap.equipment().iter()) {
                let Some(alias) = game_data
                    .item_by_id(item.def.id)
                    .and_then(|game_item| game_item.alias.as_deref())
                else {
                    continue;
                };
                let Some(kind) = lost_tool_kind(alias) else {
                    continue;
                };
                if let Some(existing) = baseline
                    .tools
                    .iter_mut()
                    .find(|existing| existing.id == item.def.id && existing.kind == kind)
                {
                    if existing.count == 0 {
                        existing.count = item.count;
                    } else {
                        existing.count = existing.count.saturating_add(item.count);
                    }
                } else {
                    baseline.tools.push(LostToolItem {
                        id: item.def.id,
                        count: item.count,
                        kind,
                        head_id: lost_tool_head_id(game_data, alias, kind),
                    });
                }
            }
            baseline.tools.retain(|tool| tool.count > 0);
        } else {
            baseline.tools.clear();
        }
        self.capture_lost_tool_ground_baseline(snap);
    }

    fn capture_lost_tool_ground_baseline(&mut self, snap: &GameSnapshot) {
        let baseline = &mut self.tool_baseline;
        baseline.tick = Some(snap.tick());
        baseline.ground_heads.clear();
        baseline
            .ground_heads
            .extend(snap.ground_items().iter().filter_map(|ground| {
                Some(LostToolGroundHead {
                    id: ground.def.id,
                    tile: (ground.tile.x, ground.tile.z, ground.tile.level),
                    count: ground.count,
                    kind: tool_part(ground.def.name.as_deref(), "head")?,
                })
            }));
    }

    pub(super) fn lost_tool_ground_count_increased(
        &self,
        snap: &GameSnapshot,
        id: i32,
        tile: (i32, i32, i32),
        kind: bool,
    ) -> bool {
        let current: i64 = snap
            .ground_items()
            .iter()
            .filter(|ground| {
                ground.def.id == id && (ground.tile.x, ground.tile.z, ground.tile.level) == tile
            })
            .map(|ground| i64::from(ground.count))
            .sum();
        let previous: i64 = self
            .tool_baseline
            .ground_heads
            .iter()
            .filter(|ground| ground.id == id && ground.tile == tile && ground.kind == kind)
            .map(|ground| i64::from(ground.count))
            .sum();
        current > previous
    }

    /// Each handle accepts every head tier of its part kind. The default
    /// switch branch sends `dm_default`, "Nothing interesting happens." Only
    /// the server line counts. A player line with the same text must not stop
    /// the repair.
    pub(super) fn observe_lost_tool_refit_rejection(&mut self, snap: &GameSnapshot) {
        let Some(after_sequence) = self.tool_run().and_then(|run| run.refit_after_sequence) else {
            return;
        };
        let rejected = server_chat_has_after(snap, after_sequence, |text| {
            text.trim() == "Nothing interesting happens."
        });
        if rejected {
            if let Some(Family::LostTool(run)) =
                self.active.as_mut().map(|active| &mut active.family)
            {
                run.refit_after_sequence = None;
            }
            self.tool_stalled = true;
            self.end_solver();
        }
    }

    /// One lost-tool step: guards, the content-window head search, the target
    /// tracker, the pack-full drop and the reattach send.
    pub(super) fn step_lost_tool<D: Driver>(&mut self, driver: &mut D, snap: &GameSnapshot) {
        let Some((handle, handle_worn, kind)) = tool_handles(snap) else {
            self.end_solver();
            return;
        };
        if self.tool_recovery().is_none() {
            self.begin_lost_tool(snap);
        }
        let Some((event_tick, expected_head_id, origin_tiles, mut target)) =
            self.recovery_fields_for_kind(kind)
        else {
            self.end_solver();
            return;
        };
        let tick = snap.tick();
        if target.is_none() && !expected_head_in_pack(snap, expected_head_id) {
            if let Some(candidate) =
                self.find_head_candidate(snap, origin_tiles, expected_head_id, kind, tick)
            {
                target = Some(candidate);
                self.set_tool_target(candidate);
            }
        }
        let target_id = target.map(|t| t.id).or(expected_head_id);
        let head_inv = target_id.and_then(|id| item_in_pack(snap, id));
        if target.is_none() && head_inv.is_none() {
            self.lost_tool_no_target(driver, snap, handle_worn, event_tick, tick);
            return;
        }
        let head_ground = if let Some(t) = target {
            match self.lost_tool_track(snap, t, head_inv, origin_tiles, tick) {
                TrackResult::Stop => return,
                TrackResult::Continue(hg) => hg,
            }
        } else {
            None
        };
        let send = ToolSend {
            handle,
            handle_worn,
            head_inv,
            head_ground,
        };
        self.lost_tool_send(driver, snap, send);
    }

    fn recovery_fields_for_kind(&mut self, kind: bool) -> Option<RecoveryTargetFields> {
        let (recovery_kind, event_tick, expected_head_id, origin_tiles, target) =
            self.tool_recovery_fields()?;
        if recovery_kind != kind {
            self.tool_stalled = true;
            return None;
        }
        Some((event_tick, expected_head_id, origin_tiles, target))
    }

    /// The nearest content-eligible ground head of this kind that appeared
    /// since the baseline, or none.
    fn find_head_candidate(
        &self,
        snap: &GameSnapshot,
        origin_tiles: [Option<(i32, i32, i32)>; 2],
        expected_head_id: Option<i32>,
        kind: bool,
        tick: u32,
    ) -> Option<LostToolTarget> {
        snap.ground_items()
            .iter()
            .filter_map(|ground| {
                let distance = lost_tool_landing_distance(
                    origin_tiles,
                    (ground.tile.x, ground.tile.z, ground.tile.level),
                )?;
                if tool_part(ground.def.name.as_deref(), "head") != Some(kind)
                    || head_id_mismatch(expected_head_id, ground.def.id)
                    || !self.lost_tool_ground_count_increased(
                        snap,
                        ground.def.id,
                        (ground.tile.x, ground.tile.z, ground.tile.level),
                        kind,
                    )
                {
                    return None;
                }
                Some((ground, distance))
            })
            .min_by_key(|(ground, distance)| {
                (
                    *distance,
                    ground.tile.level,
                    ground.tile.x,
                    ground.tile.z,
                    ground.def.id,
                )
            })
            .map(|(ground, _)| LostToolTarget {
                id: ground.def.id,
                tile: (ground.tile.x, ground.tile.z, ground.tile.level),
                spawn_tick: tick,
                missing_since_tick: None,
            })
    }

    /// Track the aimed target: settle a loss once the head is missing from a
    /// confirmed scene or its lifetime elapsed, and clear a stale miss.
    fn lost_tool_track<'a>(
        &mut self,
        snap: &'a GameSnapshot,
        mut target: LostToolTarget,
        head_inv: Option<&api::snapshot::ItemView>,
        origin_tiles: [Option<(i32, i32, i32)>; 2],
        tick: u32,
    ) -> TrackResult<'a> {
        let target_ground = snap.ground_items().iter().find(|ground| {
            ground.def.id == target.id
                && (ground.tile.x, ground.tile.z, ground.tile.level) == target.tile
        });
        let head_ground = target_ground.filter(|ground| {
            lost_tool_landing_distance(
                origin_tiles,
                (ground.tile.x, ground.tile.z, ground.tile.level),
            )
            .is_some()
        });
        let target_missing_in_scene =
            target_ground.is_none() && lost_tool_tile_in_scene(snap, target.tile);
        let lifetime_elapsed =
            tick.wrapping_sub(target.spawn_tick) >= LOST_TOOL_GROUND_LIFETIME_TICKS;
        if head_inv.is_none() && (target_missing_in_scene || lifetime_elapsed) {
            if target
                .missing_since_tick
                .is_some_and(|missing| tick.wrapping_sub(missing) >= 1)
            {
                self.tool_stalled = true;
                self.end_solver();
                return TrackResult::Stop;
            }
            if target.missing_since_tick.is_none() {
                target.missing_since_tick = Some(tick);
                self.set_tool_target(target);
            }
            return TrackResult::Stop;
        }
        if target.missing_since_tick.is_some() {
            target.missing_since_tick = None;
            self.set_tool_target(target);
        }
        if head_inv.is_none() && head_ground.is_none() {
            return TrackResult::Stop;
        }
        TrackResult::Continue(head_ground)
    }

    /// No target and no head in the pack: the content window is still open, so
    /// drop pack junk or remove the worn handle and wait for the head.
    fn lost_tool_no_target<D: Driver>(
        &mut self,
        driver: &mut D,
        snap: &GameSnapshot,
        handle_worn: Option<&api::snapshot::ItemView>,
        event_tick: u32,
        tick: u32,
    ) {
        if pack_full(snap) && sacrificial_item(snap).is_none() {
            self.tool_stalled = true;
            self.end_solver();
            return;
        }
        if tick.wrapping_sub(event_tick) >= LOST_TOOL_SPAWN_GRACE_TICKS {
            self.tool_stalled = true;
            self.end_solver();
            return;
        }
        if let Some(handle) = handle_worn {
            if pack_full(snap) {
                if let Some(junk) = sacrificial_item(snap) {
                    let mut ix = Interactions::new(snap, driver);
                    let _ =
                        ix.interact(OpTarget::Item(junk), ActionSpec::Label("Drop".to_string()));
                }
            } else {
                let mut ix = Interactions::new(snap, driver);
                let _ = ix.interact(
                    OpTarget::Item(handle),
                    ActionSpec::Label("Remove".to_string()),
                );
            }
        }
    }

    /// The pack is full with nothing to drop, or the reattach send: Remove the
    /// worn handle, use the head on it, or take the ground head.
    fn lost_tool_send<D: Driver>(
        &mut self,
        driver: &mut D,
        snap: &GameSnapshot,
        send: ToolSend<'_>,
    ) {
        if (send.handle_worn.is_some() || send.head_inv.is_none()) && pack_full(snap) {
            if !try_drop_pack_junk(snap, driver) {
                self.tool_stalled = true;
                self.end_solver();
            }
            return;
        }
        let refit_cutoff = self.chat_seen;
        let mut ix = Interactions::new(snap, driver);
        let result = if send.handle_worn.is_some() {
            ix.interact(
                OpTarget::Item(send.handle),
                ActionSpec::Label("Remove".to_string()),
            )
        } else if let Some(head) = send.head_inv {
            ix.use_item_on(head, OpTarget::Item(send.handle))
        } else if let Some(head) = send.head_ground {
            ix.interact(
                OpTarget::GroundItem(head),
                ActionSpec::Label("Take".to_string()),
            )
        } else {
            return;
        };
        if send.handle_worn.is_none()
            && send.head_inv.is_some()
            && matches!(result, SendResult::Sent { .. })
        {
            self.tool_run_mut()
                .refit_after_sequence
                .get_or_insert(refit_cutoff);
        }
    }
}

fn try_drop_pack_junk(snap: &GameSnapshot, driver: &mut dyn Driver) -> bool {
    let Some(junk) = sacrificial_item(snap) else {
        return false;
    };
    let mut ix = Interactions::new(snap, driver);
    let _ = ix.interact(OpTarget::Item(junk), ActionSpec::Label("Drop".to_string()));
    true
}

fn lost_tool_tile_in_scene(snap: &GameSnapshot, (x, z, level): (i32, i32, i32)) -> bool {
    let scene = snap.scene();
    if !scene.available || scene.level != level {
        return false;
    }
    let Some(local_x) = x.checked_sub(scene.base_x) else {
        return false;
    };
    let Some(local_z) = z.checked_sub(scene.base_z) else {
        return false;
    };
    local_x >= 0 && local_x < scene.width && local_z >= 0 && local_z < scene.height
}

/// Distance from an observed event-origin candidate to a content-eligible
/// landing tile. The player can move between those two snapshots.
fn lost_tool_landing_distance(
    origins: [Option<(i32, i32, i32)>; 2],
    tile: (i32, i32, i32),
) -> Option<i32> {
    origins
        .into_iter()
        .flatten()
        .filter_map(|(origin_x, origin_z, origin_level)| {
            if tile.2 != origin_level {
                return None;
            }
            let distance = cheb((origin_x, origin_z), (tile.0, tile.1));
            (0..=LOST_TOOL_RADIUS)
                .contains(&distance)
                .then_some(distance)
        })
        .min()
}

fn lost_tool_kind(alias: &str) -> Option<bool> {
    let alias = alias.strip_prefix("macro_").unwrap_or(alias);
    if alias
        .strip_suffix("_pickaxe")
        .is_some_and(|tier| !tier.is_empty())
    {
        Some(true)
    } else if alias
        .strip_suffix("_axe")
        .is_some_and(|tier| !tier.is_empty())
    {
        Some(false)
    } else {
        None
    }
}

fn lost_tool_head_id(game_data: &SelectedGameData, tool_alias: &str, kind: bool) -> Option<i32> {
    let tool_alias = tool_alias.strip_prefix("macro_").unwrap_or(tool_alias);
    let (tier, part) = if kind {
        (tool_alias.strip_suffix("_pickaxe")?, "_pickaxehead")
    } else {
        (tool_alias.strip_suffix("_axe")?, "_hatchethead")
    };
    game_data.items().iter().find_map(|item| {
        let alias = item.alias.as_deref()?.strip_prefix("macro_")?;
        (alias.strip_prefix(tier)? == part).then_some(item.id)
    })
}
