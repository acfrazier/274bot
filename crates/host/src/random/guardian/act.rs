//! The act machine: continue an in-flight dialog on its own handle, drive the
//! in-flight non-dialog act to completion, or start one on a fresh event.
/// Resolution is per kind: signature change (walk-to-range kinds), loc no
/// longer underfoot (hazard), lamp left the inventory (lamp).
use super::*;

use super::dialog::DialogHandle;
use super::fight::FightDesk;

/// The shared inputs of one act step, bundled so the act machine stays within
/// the argument budget.
#[derive(Clone, Copy)]
pub(super) struct ActInputs<'a> {
    pub(super) snap: &'a GameSnapshot,
    pub(super) ev: Option<&'a DetectedRandom>,
    pub(super) settings: &'a ProfileSettings,
    pub(super) now_ms: u64,
}

impl Guardian {
    /// One send per game tick. The in-flight dialog continues on its own
    /// handle; everything else goes through the solver machine.
    pub(super) fn act<D: Driver>(
        &mut self,
        driver: &mut D,
        inputs: ActInputs<'_>,
        desk: &mut FightDesk<'_, '_, '_>,
    ) {
        if let Some(handle) = self.dialog() {
            self.continue_dialog_act(driver, inputs, handle);
            return;
        }
        self.act_solver(driver, inputs, desk);
    }
    fn continue_dialog_act<D: Driver>(
        &mut self,
        driver: &mut D,
        inputs: ActInputs<'_>,
        handle: DialogHandle,
    ) {
        if u32::from(handle.continues) >= MAX_CONTINUES {
            self.clear_handle();
            return;
        }
        let mut ix = Interactions::new(inputs.snap, driver);
        let result = if inputs.snap.chat_options().is_empty() {
            ix.continue_dialog(None)
        } else {
            ix.answer_choice(1)
        };
        match result {
            SendResult::Sent { .. } => {
                if let Some(handle) = self.dialog_mut() {
                    handle.continues = handle.continues.saturating_add(1);
                }
            }
            SendResult::Refused { .. } => self.note_refused_dialog(inputs.snap, handle),
        }
    }

    /// Spec: stop when continue refuses. Keep one tick after Talk-to for chat
    /// to open; clear once chat is still closed and a continue/answer has
    /// refused.
    fn note_refused_dialog(&mut self, snap: &GameSnapshot, handle: DialogHandle) {
        if !chat_is_open(snap) {
            if handle.continues == 0 {
                if let Some(handle) = self.dialog_mut() {
                    handle.continues = 1;
                }
            } else {
                self.clear_handle();
            }
        }
    }

    /// The non-dialog act machine: drive the in-flight act to completion, or
    /// start one on a fresh event (trapped kinds and the dialog handle never
    /// get here).
    pub(super) fn act_solver<D: Driver>(
        &mut self,
        driver: &mut D,
        inputs: ActInputs<'_>,
        desk: &mut FightDesk<'_, '_, '_>,
    ) {
        if self.acting_kind() == Some(RandomKind::Lamp) && self.lamp_flow().confirmed {
            self.step_lamp(driver, inputs.snap, inputs.settings);
            return;
        }
        let Some(ev) = inputs.ev else {
            self.resolve_in_flight(driver, inputs.snap);
            return;
        };
        if !ev.ours && ev.kind != RandomKind::Pick {
            self.resolve_in_flight(driver, inputs.snap);
            return;
        }
        if self.acting() {
            self.continue_or_replace_act(driver, inputs, desk, ev);
            return;
        }
        self.begin_family_act(driver, inputs, desk, ev);
    }

    fn resolve_in_flight<D: Driver>(&mut self, driver: &mut D, snap: &GameSnapshot) {
        if self.acting() {
            let walk_back = self.acting_kind() == Some(RandomKind::Evade) && self.evade.is_none();
            self.resolve(driver, snap, walk_back);
        }
    }

    fn continue_or_replace_act<D: Driver>(
        &mut self,
        driver: &mut D,
        inputs: ActInputs<'_>,
        desk: &mut FightDesk<'_, '_, '_>,
        ev: &DetectedRandom,
    ) {
        let same_evade = self.acting_kind() != Some(RandomKind::Evade)
            || self
                .evade
                .as_ref()
                .is_some_and(|state| ev.npc_index == Some(state.index));
        if Some(ev.kind) != self.acting_kind() || !same_evade {
            let walk_back = self.acting_kind() == Some(RandomKind::Evade) && self.evade.is_none();
            self.resolve(driver, inputs.snap, walk_back);
        } else {
            self.adopt_episode(ev.kind);
            self.step_act(driver, inputs, desk, ev);
        }
    }

    fn begin_family_act<D: Driver>(
        &mut self,
        driver: &mut D,
        inputs: ActInputs<'_>,
        desk: &mut FightDesk<'_, '_, '_>,
        ev: &DetectedRandom,
    ) {
        self.begin_solver(ev.kind);
        match ev.kind {
            RandomKind::Evade => {
                *self.evade_run_mut() = EvadeRun {
                    flee_from: inputs.snap.tile().map(|(x, z, _)| (x, z)),
                    ..EvadeRun::default()
                };
            }
            RandomKind::LostTool => {
                self.begin_lost_tool(inputs.snap);
                self.note_tool_worn(inputs.snap);
            }
            _ => {}
        }
        self.step_act(driver, inputs, desk, ev);
    }

    /// Remember whether the handle was worn so the reattached tool is
    /// re-wielded on resolve.
    fn note_tool_worn(&mut self, snap: &GameSnapshot) {
        let was_worn = snap
            .equipment()
            .iter()
            .any(|i| is_tool_handle(i.def.name.as_deref()));
        let handle_base = snap
            .equipment()
            .iter()
            .chain(snap.inventory().iter())
            .find(|i| is_tool_handle(i.def.name.as_deref()))
            .and_then(|i| i.def.name.as_deref())
            .map(|n| {
                n.trim()
                    .trim_end_matches("handle")
                    .trim_end_matches("Handle")
                    .trim()
                    .to_lowercase()
            });
        let run = self.tool_run_mut();
        run.was_worn = was_worn;
        run.handle_base = handle_base;
    }

    /// One step of the in-flight (or freshly started) non-dialog act, per kind.
    fn step_act<D: Driver>(
        &mut self,
        driver: &mut D,
        inputs: ActInputs<'_>,
        desk: &mut FightDesk<'_, '_, '_>,
        ev: &DetectedRandom,
    ) {
        let Some(kind) = self.acting_kind() else {
            return;
        };
        match kind {
            RandomKind::Dialog => {
                self.step_dialog(driver, inputs.snap, ev, inputs.now_ms);
            }
            RandomKind::Pick => self.step_pick(driver, inputs.snap, ev, inputs.now_ms),
            RandomKind::Evade => {
                self.step_evade(driver, inputs.snap, ev, inputs.settings, desk);
            }
            RandomKind::Hazard => self.step_hazard(driver, inputs.snap),
            RandomKind::LostGear => self.step_lost_gear(driver, inputs.snap, ev),
            _ => self.step_fallback_act(driver, inputs, kind),
        }
    }

    fn step_fallback_act<D: Driver>(
        &mut self,
        driver: &mut D,
        inputs: ActInputs<'_>,
        kind: RandomKind,
    ) {
        match kind {
            RandomKind::Lamp => self.step_lamp(driver, inputs.snap, inputs.settings),
            RandomKind::LostTool => self.step_lost_tool(driver, inputs.snap),
            RandomKind::Mime => self.step_mime(driver, inputs.snap),
            RandomKind::Box => self.step_box(driver, inputs.snap),
            RandomKind::Maze => self.step_maze(driver, inputs.snap),
            _ => {}
        }
    }

    /// The event resolved (gone, changed kind, or no longer ours): clear the
    /// in-flight latch and finish the kind's tail work — the evade walk-back
    /// toward the pre-flee tile, and the lost-tool re-wield of a worn handle.
    fn resolve<D: Driver>(&mut self, driver: &mut D, snap: &GameSnapshot, walk_back: bool) {
        if self.acting_kind() == Some(RandomKind::Evade) && walk_back {
            if let Some((fx, fz)) = self.evade_run().flee_from {
                walk(driver, fx, fz);
            }
        }
        if self.acting_kind() == Some(RandomKind::LostTool) {
            self.rewear_lost_tool(driver, snap);
        }
        self.end_solver();
        self.end_any_family();
        self.clear_lamp();
    }

    /// Content handles omit the tier: "Axe handle" can restore "Rune axe".
    /// Re-wield only a formerly worn tool; Gatherer also validates its gates.
    fn rewear_lost_tool<D: Driver>(&mut self, driver: &mut D, snap: &GameSnapshot) {
        let Some(base) = self
            .tool_run()
            .filter(|run| run.was_worn)
            .and_then(|run| run.handle_base.as_deref())
            .and_then(|n| n.rsplit(' ').next())
        else {
            return;
        };
        let Some(tool) = snap.inventory().iter().find(|i| tool_matches_base(i, base)) else {
            return;
        };
        let mut ix = Interactions::new(snap, driver);
        let _ = ix.wear(tool.def.id);
    }

    fn step_hazard<D: Driver>(&mut self, driver: &mut D, snap: &GameSnapshot) {
        let Some((px, pz, _)) = snap.tile() else {
            return;
        };
        let Some(hazard) = snap.locs().iter().find(|loc| {
            is_hazard_loc_name(loc.name.as_deref()) && cheb((px, pz), (loc.tile.x, loc.tile.z)) <= 2
        }) else {
            self.end_solver();
            return;
        };
        for (x, z) in
            hazard_flee_candidates_in_scene(snap, (px, pz), (hazard.tile.x, hazard.tile.z))
        {
            if walk(driver, x, z) {
                break;
            }
        }
    }

    /// Take the named lost fishing gear from the ground (Chebyshev ≤ 10, the
    /// client walks the take). A full pack drops one sacrificial item first so
    /// the Take lands.
    fn step_lost_gear<D: Driver>(
        &mut self,
        driver: &mut D,
        snap: &GameSnapshot,
        ev: &DetectedRandom,
    ) {
        let gear = ev.name.as_str();
        let Some(item) = snap
            .ground_items()
            .iter()
            .find(|g| g.distance <= LOST_GEAR_RADIUS && item_named(g.def.name.as_deref(), gear))
        else {
            self.end_solver();
            return;
        };
        if pack_full(snap) {
            if let Some(junk) = sacrificial_item(snap) {
                let mut ix = Interactions::new(snap, driver);
                let _ = ix.interact(OpTarget::Item(junk), ActionSpec::Label("Drop".to_string()));
                return;
            }
        }
        let mut ix = Interactions::new(snap, driver);
        match ix.interact(
            OpTarget::GroundItem(item),
            ActionSpec::Label("Take".to_string()),
        ) {
            SendResult::Sent { .. } => {}
            SendResult::Refused { .. } => self.end_solver(),
        }
    }
}

fn last_word_is(name: &str, base: &str) -> bool {
    name.trim()
        .rsplit(' ')
        .next()
        .is_some_and(|last| last.eq_ignore_ascii_case(base))
}

fn tool_matches_base(item: &api::snapshot::ItemView, base: &str) -> bool {
    item.def
        .name
        .as_deref()
        .is_some_and(|name| last_word_is(name, base))
}
