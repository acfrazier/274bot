//! Snapshot checks for [`Proof`] predicates: the shared check entry points,
//! the per-family check implementations and the snapshot helpers they share.

use api::obj_names::ObjNames;
use api::snapshot::{GameSnapshot, GroundItemView, LocView, WorldTile};
use nav_planner::arrival::arrived;
use nav_planner::tile::{chebyshev, Tile};

use super::inventory::inv_id_count;
use super::{DeltaBaseline, DeltaBaselineKind, Proof};

impl Proof {
    /// Whether the predicate holds on `snap`. `names` resolves `Item`
    /// predicates (name → obj id); `None` when the runner has no obj
    /// table, which makes every `Item` predicate fail.
    pub fn check(&self, snap: &GameSnapshot, names: Option<&ObjNames>) -> bool {
        self.check_with_xp_baselines(snap, names, None)
    }

    /// Like [`Proof::check`], but `StatXpGain` reads the runner's cumulative
    /// XP baselines (`None` makes every `StatXpGain` fail).
    pub fn check_with_xp_baselines(
        &self,
        snap: &GameSnapshot,
        names: Option<&ObjNames>,
        xp_baselines: Option<&[(i32, i32)]>,
    ) -> bool {
        self.check_with_xp_context(snap, names, xp_baselines, None)
    }

    /// Like [`Proof::check_with_xp_baselines`], with the current step's
    /// independently captured XP baseline for [`Proof::FreshStatXpGain`].
    pub fn check_with_xp_context(
        &self,
        snap: &GameSnapshot,
        names: Option<&ObjNames>,
        xp_baselines: Option<&[(i32, i32)]>,
        fresh_xp_baseline: Option<(i32, i32)>,
    ) -> bool {
        self.check_with_delta_context(snap, names, xp_baselines, fresh_xp_baseline, None)
    }

    pub(crate) fn check_with_delta_context(
        &self,
        snap: &GameSnapshot,
        names: Option<&ObjNames>,
        xp_baselines: Option<&[(i32, i32)]>,
        fresh_xp_baseline: Option<(i32, i32)>,
        delta_baselines: Option<&[DeltaBaseline]>,
    ) -> bool {
        match self {
            Proof::All(proofs) => proofs.iter().all(|proof| {
                proof.check_with_delta_context(
                    snap,
                    names,
                    xp_baselines,
                    fresh_xp_baseline,
                    delta_baselines,
                )
            }),
            Proof::Item { .. }
            | Proof::ItemAtMost { .. }
            | Proof::ItemId { .. }
            | Proof::ItemIdAtMost { .. }
            | Proof::ProductDelta { .. }
            | Proof::InputConsumed { .. }
            | Proof::ItemIdAny { .. }
            | Proof::ItemIdInFullPack { .. }
            | Proof::ClueReplaced { .. } => self.check_inventory(snap, names, delta_baselines),
            Proof::EquipmentId { .. }
            | Proof::BankItem { .. }
            | Proof::BankItemAtMost { .. }
            | Proof::BankItemId { .. }
            | Proof::BankItemIdAny { .. }
            | Proof::BankItemIdAtMost { .. }
            | Proof::BankClosed
            | Proof::BankOpen
            | Proof::AmountPrompt => self.check_bank(snap, names),
            Proof::Arrived { .. }
            | Proof::ArrivedNear { .. }
            | Proof::ArrivedRing { .. }
            | Proof::VisitedWithin { .. }
            | Proof::EssenceMine => self.check_arrival(snap),
            Proof::ScriptReceipt { .. }
            | Proof::ScriptRunning
            | Proof::ScriptIdle
            | Proof::ClueProtectWindow { .. }
            | Proof::CameraDelta
            | Proof::ChatChoice
            | Proof::QuestDone { .. }
            | Proof::TutorialClosed
            | Proof::ChatClosed
            | Proof::ActiveContinue
            | Proof::NoActiveContinue => self.check_lifecycle(snap),
            Proof::SideTabAvailable { .. }
            | Proof::Varp { .. }
            | Proof::VarpExact { .. }
            | Proof::VarbitEquals { .. }
            | Proof::Stat { .. }
            | Proof::StatAtMost { .. }
            | Proof::Chat { .. }
            | Proof::FreshTutorial => self.check_stats(snap),
            Proof::FreshChat { .. }
            | Proof::FreshChatSincePreviousStep { .. }
            | Proof::FreshQuestCompletion { .. }
            | Proof::WorldSpeedChanged { .. }
            | Proof::StatXpGain { .. }
            | Proof::FreshStatXpGain { .. }
            | Proof::XpDelta { .. } => {
                self.check_freshness(snap, xp_baselines, fresh_xp_baseline, delta_baselines)
            }
            Proof::NpcAt { .. }
            | Proof::NpcNear { .. }
            | Proof::NpcIdsAbsentNear { .. }
            | Proof::GroundItemIdsAbsentNear { .. }
            | Proof::NpcNameNear { .. }
            | Proof::NpcNameTargetingLocal { .. }
            | Proof::NpcNameUnengagedInSight { .. }
            | Proof::LocalTargetingNpcName { .. } => self.check_npcs(snap),
            Proof::LocIdNear { .. }
            | Proof::LocActionNear { .. }
            | Proof::LoggedOut
            | Proof::IngameScene2
            | Proof::RenderViewReady { .. }
            | Proof::MenuHasEntry { .. }
            | Proof::ActorChatStyle { .. }
            | Proof::OverheadText { .. }
            | Proof::OverheadTextLifetime { .. } => self.check_loc(snap),
        }
    }

    /// Capture only the exact inventory/stat baselines named by this proof.
    /// The runner calls this when the proof is armed, never on an unarmed poll.
    pub(crate) fn capture_delta_baselines(
        &self,
        snap: &GameSnapshot,
        session: u64,
        baselines: &mut Vec<DeltaBaseline>,
    ) {
        match self {
            Proof::All(proofs) => {
                for proof in *proofs {
                    proof.capture_delta_baselines(snap, session, baselines);
                }
            }
            Proof::ProductDelta { id, .. } | Proof::InputConsumed { id, .. }
                if snap.ingame() && snap.scene_state() == 2 && snap.inventory_ready() =>
            {
                push_delta_baseline(
                    baselines,
                    DeltaBaselineKind::InventoryItem,
                    *id,
                    inv_id_count(snap, *id),
                    session,
                );
            }
            Proof::XpDelta { id, .. } if snap.ingame() && snap.scene_state() == 2 => {
                if let Some(value) = stat_xp(snap, *id) {
                    push_delta_baseline(baselines, DeltaBaselineKind::StatXp, *id, value, session);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn ground_guard_contains(&self, item: &GroundItemView) -> bool {
        match self {
            Self::GroundItemIdsAbsentNear {
                ids,
                x,
                z,
                level,
                radius,
            } => {
                item.count > 0
                    && ids.contains(&item.def.id)
                    && item.tile.level == *level
                    && (item.tile.x - x).abs().max((item.tile.z - z).abs()) <= *radius
            }
            _ => false,
        }
    }

    /// Bank and interface checks. `names` resolves `BankItem` predicates.
    fn check_bank(&self, snap: &GameSnapshot, names: Option<&ObjNames>) -> bool {
        match self {
            Proof::EquipmentId { id } => snap.equipment().iter().any(|item| item.def.id == *id),
            Proof::BankItem { name, count } | Proof::BankItemAtMost { name, count } => {
                let Some(got) = fresh_bank_total(snap, names, name) else {
                    return false;
                };
                if matches!(self, Proof::BankItem { .. }) {
                    got >= *count
                } else {
                    got <= *count
                }
            }
            Proof::BankItemId { id, count } | Proof::BankItemIdAtMost { id, count } => {
                let Some(got) = fresh_bank_id_total(snap, *id) else {
                    return false;
                };
                if matches!(self, Proof::BankItemId { .. }) {
                    got >= *count
                } else {
                    got <= *count
                }
            }
            Proof::BankItemIdAny { ids, count } => {
                let Some(got) = fresh_bank_ids_total(snap, ids) else {
                    return false;
                };
                got >= *count
            }
            Proof::BankClosed => {
                snap.ingame()
                    && snap.scene_state() == 2
                    && snap.bank_component_id() < 0
                    && !snap.bank_loaded()
            }
            Proof::AmountPrompt => snap.ingame() && snap.count_dialog_open(),
            Proof::BankOpen => fresh_bank(snap),
            _ => false,
        }
    }

    /// Arrival and tile-family checks.
    fn check_arrival(&self, snap: &GameSnapshot) -> bool {
        match self {
            Proof::Arrived { x, z, level } => snap.tile().is_some_and(|(tx, tz, tl)| {
                arrived(
                    Tile {
                        x: tx,
                        z: tz,
                        level: tl,
                    },
                    Tile {
                        x: *x,
                        z: *z,
                        level: *level,
                    },
                    true,
                )
            }),
            Proof::ArrivedNear {
                x,
                z,
                level,
                radius,
            } => snap.tile().is_some_and(|(tx, tz, tl)| {
                tl == *level
                    && chebyshev(
                        Tile {
                            x: tx,
                            z: tz,
                            level: tl,
                        },
                        Tile {
                            x: *x,
                            z: *z,
                            level: *level,
                        },
                    ) <= *radius
            }),
            Proof::ArrivedRing {
                x,
                z,
                level,
                min,
                max,
            } => snap.tile().is_some_and(|(tx, tz, tl)| {
                let here = Tile {
                    x: tx,
                    z: tz,
                    level: tl,
                };
                let center = Tile {
                    x: *x,
                    z: *z,
                    level: *level,
                };
                tl == *level && (*min..=*max).contains(&chebyshev(here, center))
            }),
            Proof::EssenceMine => snap.tile().is_some_and(|(tx, tz, tl)| {
                nav_planner::essence::in_essence_mine(WorldTile {
                    x: tx,
                    z: tz,
                    level: tl,
                })
            }),
            _ => false,
        }
    }

    /// Lifecycle and receipt checks. Lifecycle and receipt proofs are
    /// host-fed, never snapshot state.
    fn check_lifecycle(&self, snap: &GameSnapshot) -> bool {
        match self {
            Proof::ScriptReceipt { .. }
            | Proof::ScriptRunning
            | Proof::ScriptIdle
            | Proof::ClueProtectWindow { .. }
            | Proof::CameraDelta => false,
            Proof::ChatChoice => !snap.chat_options().is_empty(),
            Proof::QuestDone { name } => nav_planner::WorldState::from_snapshot(snap)
                .quests
                .contains(*name),
            Proof::TutorialClosed => snap.modals().tutorial == -1,
            Proof::ChatClosed => snap.modals().chat == -1,
            Proof::ActiveContinue => active_continue(snap),
            Proof::NoActiveContinue => !active_continue(snap),
            _ => false,
        }
    }

    /// Stat, varp and chat checks.
    fn check_stats(&self, snap: &GameSnapshot) -> bool {
        match self {
            Proof::SideTabAvailable { index } => snap
                .side_tabs()
                .iter()
                .find(|t| t.index == *index)
                .is_some_and(|t| t.available),
            Proof::Varp { id, min } => snap
                .varps()
                .iter()
                .find(|v| v.index == *id)
                .is_some_and(|v| v.value >= *min),
            Proof::VarpExact { id, value } => snap
                .varps()
                .iter()
                .find(|v| v.index == *id)
                .is_some_and(|v| v.value == *value),
            Proof::VarbitEquals { .. } => false,
            Proof::Stat { id, min } => stat_value(snap, *id).is_some_and(|v| v >= *min),
            Proof::StatAtMost { id, max } => stat_value(snap, *id).is_some_and(|v| v <= *max),
            // Newest line only (`snap.chat()` is the ring head). A line a
            // later message has covered does not satisfy this arm; the
            // fresh arms below scan the ring against a runner baseline.
            Proof::Chat { needle } => snap.chat().is_some_and(|c| c.contains(needle)),
            // Freshness needs the runner's post-relog baseline (see
            // `ScenarioRunner::holds`); a bare snapshot check fails closed.
            Proof::FreshTutorial => false,
            _ => false,
        }
    }

    /// Freshness and XP checks. Freshness needs the runner's baselines
    /// (see `ScenarioRunner::holds`); a bare snapshot check fails closed.
    fn check_freshness(
        &self,
        snap: &GameSnapshot,
        xp_baselines: Option<&[(i32, i32)]>,
        fresh_xp_baseline: Option<(i32, i32)>,
        delta_baselines: Option<&[DeltaBaseline]>,
    ) -> bool {
        match self {
            Proof::FreshChat { .. }
            | Proof::FreshChatSincePreviousStep { .. }
            | Proof::FreshQuestCompletion { .. }
            | Proof::WorldSpeedChanged { .. } => false,
            Proof::StatXpGain { id, min } => {
                let Some(baselines) = xp_baselines else {
                    return false;
                };
                let Some(baseline) = find_baseline(baselines, *id) else {
                    return false;
                };
                stat_xp(snap, *id).is_some_and(|cur| cur - baseline >= *min)
            }
            Proof::FreshStatXpGain { id, min } => {
                let Some((baseline_id, baseline)) = fresh_xp_baseline else {
                    return false;
                };
                if baseline_id != *id {
                    return false;
                }
                stat_xp(snap, *id).is_some_and(|cur| cur - baseline >= *min)
            }
            Proof::XpDelta { id, min } => {
                let Some(baseline) =
                    baseline_delta_row(delta_baselines, DeltaBaselineKind::StatXp, *id)
                else {
                    return false;
                };
                snap.ingame()
                    && snap.scene_state() == 2
                    && stat_xp(snap, *id)
                        .is_some_and(|current| current.saturating_sub(baseline.value) >= *min)
            }
            _ => false,
        }
    }

    /// NPC and ground-item checks.
    /// Loc, state and interface checks.
    fn check_loc(&self, snap: &GameSnapshot) -> bool {
        match self {
            Proof::LocIdNear {
                id,
                x,
                z,
                level,
                radius,
            } => loc_ready(snap) && loc_near(snap, *id, *x, *z, *level, *radius).is_some(),
            Proof::LocActionNear {
                id,
                x,
                z,
                level,
                radius,
                action,
                present,
            } => {
                if !loc_ready(snap) {
                    return false;
                }
                let has = loc_near(snap, *id, *x, *z, *level, *radius)
                    .is_some_and(|loc| loc_action_matches(loc, action));
                has == *present
            }
            Proof::MenuHasEntry { .. }
            | Proof::ActorChatStyle { .. }
            | Proof::OverheadText { .. }
            | Proof::OverheadTextLifetime { .. } => false,
            Proof::LoggedOut => !snap.ingame(),
            Proof::IngameScene2 => snap.ingame() && snap.scene_state() == 2,
            Proof::RenderViewReady {
                x,
                z,
                level,
                orbit_yaw,
                orbit_pitch,
            } => render_view_ready(snap, *x, *z, *level, *orbit_yaw, *orbit_pitch),
            _ => false,
        }
    }
}

/// The runner XP baseline for skill `id` (`None` when absent).
fn find_baseline(baselines: &[(i32, i32)], id: i32) -> Option<i32> {
    baselines.iter().find(|(i, _)| *i == id).map(|(_, x)| *x)
}

/// The armed baseline row for `kind`/`id` (`None` when not captured).
pub(super) fn baseline_delta_row(
    delta_baselines: Option<&[DeltaBaseline]>,
    kind: DeltaBaselineKind,
    id: i32,
) -> Option<&DeltaBaseline> {
    delta_baselines?
        .iter()
        .find(|row| row.kind == kind && row.id == id)
}

/// The named bank total across loaded fresh-bank rows (`None` when the
/// bank is not fresh or there is no obj table).
fn fresh_bank_total(snap: &GameSnapshot, names: Option<&ObjNames>, name: &str) -> Option<i32> {
    if !snap.ingame()
        || snap.scene_state() != 2
        || snap.bank_component_id() < 0
        || !snap.bank_loaded()
    {
        return None;
    }
    let names = names?;
    Some(
        snap.bank()
            .iter()
            .filter(|row| names.name(row.def.id) == Some(name))
            .map(|row| row.count)
            .sum(),
    )
}

/// Bank total for obj id `id` across loaded fresh-bank rows (`None` when
/// the bank is not fresh).
fn fresh_bank_id_total(snap: &GameSnapshot, id: i32) -> Option<i32> {
    if !fresh_bank(snap) {
        return None;
    }
    Some(
        snap.bank()
            .iter()
            .filter(|row| row.def.id == id)
            .map(|row| row.count)
            .sum(),
    )
}

/// Bank total across rows whose obj id is in `ids` (`None` when the bank
/// is not fresh).
fn fresh_bank_ids_total(snap: &GameSnapshot, ids: &[i32]) -> Option<i32> {
    if !fresh_bank(snap) {
        return None;
    }
    Some(
        snap.bank()
            .iter()
            .filter(|row| ids.contains(&row.def.id))
            .map(|row| row.count)
            .sum(),
    )
}

/// Whether the snapshot's player tile stands inside the inclusive
/// rectangle on `level`. Backs [`Proof::VisitedWithin`]; the runner
/// latches it per step over observed dirty snapshots.
pub(crate) fn visited_within_contains(
    snap: &GameSnapshot,
    min_x: i32,
    max_x: i32,
    min_z: i32,
    max_z: i32,
    level: i32,
) -> bool {
    snap.tile().is_some_and(|(tx, tz, tl)| {
        tl == level && (min_x..=max_x).contains(&tx) && (min_z..=max_z).contains(&tz)
    })
}

fn render_view_ready(
    snap: &GameSnapshot,
    x: i32,
    z: i32,
    level: i32,
    orbit_yaw: i32,
    orbit_pitch: i32,
) -> bool {
    if !snap.ingame() || snap.scene_state() != 2 {
        return false;
    }
    let m = snap.modals();
    if m.main != -1 || m.side != -1 || m.chat != -1 || m.tutorial != -1 {
        return false;
    }
    if snap.chat_continue_component_id() != -1 {
        return false;
    }
    let cam = snap.camera();
    if (cam.orbit_yaw & 0x7ff) != (orbit_yaw & 0x7ff) || cam.orbit_pitch != orbit_pitch {
        return false;
    }
    snap.tile().is_some_and(|(tx, tz, tl)| {
        arrived(
            Tile {
                x: tx,
                z: tz,
                level: tl,
            },
            Tile { x, z, level },
            true,
        )
    })
}

fn push_delta_baseline(
    baselines: &mut Vec<DeltaBaseline>,
    kind: DeltaBaselineKind,
    id: i32,
    value: i32,
    session: u64,
) {
    if !baselines
        .iter()
        .any(|baseline| baseline.kind == kind && baseline.id == id && baseline.session == session)
    {
        baselines.push(DeltaBaseline {
            kind,
            id,
            value,
            session,
        });
    }
}

fn fresh_bank(snap: &GameSnapshot) -> bool {
    snap.ingame() && snap.scene_state() == 2 && snap.bank_component_id() >= 0 && snap.bank_loaded()
}

/// The single native continuation predicate used by both positive and
/// settled proofs, so they cannot drift into inconsistent inverses.
fn active_continue(snap: &GameSnapshot) -> bool {
    // BUTTON_CONTINUE == 6 (client::config::if_type::ButtonType).
    const BUTTON_CONTINUE: i32 = 6;
    snap.chat_continue_component_id() != -1
        || snap.modals().chat != -1
        || snap
            .widgets()
            .iter()
            .any(|w| w.button_type == BUTTON_CONTINUE)
}

/// XP for skill `id` from the snapshot stat table (`None` when absent).
fn stat_xp(snap: &GameSnapshot, id: i32) -> Option<i32> {
    snap.stats().iter().find(|s| s.index == id).map(|s| s.xp)
}

fn loc_ready(snap: &GameSnapshot) -> bool {
    snap.ingame() && snap.scene_state() == 2
}

fn loc_near(
    snap: &GameSnapshot,
    id: i32,
    x: i32,
    z: i32,
    level: i32,
    radius: i32,
) -> Option<&LocView> {
    snap.locs().iter().find(|loc| {
        loc.id == id
            && loc.tile.level == level
            && (loc.tile.x - x).abs().max((loc.tile.z - z).abs()) <= radius
    })
}

fn loc_action_matches(loc: &LocView, action: &str) -> bool {
    let wanted = action.trim().to_ascii_lowercase();
    loc.actions.iter().flatten().any(|op| {
        let got = op.trim().to_ascii_lowercase();
        got == wanted || got.starts_with(&wanted)
    })
}

/// A decoded stat-family value: run energy (id 16) from the run energy
/// stat, every other id from the snapshot's 25-slot effective-level
/// table (`None` for ids outside it, which fail closed).
fn stat_value(snap: &GameSnapshot, id: i32) -> Option<i32> {
    match id {
        16 => Some(snap.runenergy()),
        id => snap
            .stats()
            .iter()
            .find(|s| s.index == id)
            .map(|s| s.effective),
    }
}
