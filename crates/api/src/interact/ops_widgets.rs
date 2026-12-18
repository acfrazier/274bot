use super::dispatch::refuse;
use super::identity::component_visible;
use super::labels::{loc_has_action, loc_name_is, operation_of};
use super::opcodes::BUTTON_TARGET;
use super::ops_core::Interactions;
use super::wire::{ActionSpec, OpTarget, SendReason, SendResult, WireCommand};
use crate::snapshot::{GameSnapshot, ItemView, LocView, ReadContext, WidgetView, WorldTile};

/// The shared press gate: the live component, its pressability (not 0 /
/// BUTTON_TARGET), client-side check and visibility. Returns the component
/// id and button type to dispatch.
fn press_gate(snapshot: &GameSnapshot, widget_id: i32) -> Result<(i32, i32), SendReason> {
    let ctx = ReadContext::new(snapshot);
    let Some(live) = ctx.component(widget_id) else {
        return Err(SendReason::StaleTarget);
    };
    if live.button_type == 0 || live.button_type == BUTTON_TARGET {
        return Err(SendReason::InvalidAction);
    }
    if live.client_code > 0 {
        return Err(SendReason::ClientSideOnly);
    }
    if !component_visible(live, snapshot) {
        return Err(SendReason::ComponentNotVisible);
    }
    Ok((live.component_id, live.button_type))
}

/// Whether a pause component's ancestor chain resolves: every ancestor is
/// visible and the chain ends at a root (`parent_id == -1`) within the
/// widget count.
fn ancestor_chain_resolves<'a, 'c>(
    ctx: &'c ReadContext<'a>,
    mut ancestor: &'c WidgetView,
    snapshot: &GameSnapshot,
) -> bool {
    for _ in 0..snapshot.widgets().len() {
        if ancestor.hidden {
            return false;
        }
        if ancestor.parent_id == -1 {
            break;
        }
        let Some(parent) = ctx.component(ancestor.parent_id) else {
            return false;
        };
        ancestor = parent;
    }
    ancestor.parent_id == -1
}

/// Resolve an explicit pause component to dispatch: the live component,
/// its PAUSE button type, client-side check, visibility and ancestor chain.
fn pause_component_id(snapshot: &GameSnapshot, component_id: i32) -> Result<i32, SendReason> {
    let ctx = ReadContext::new(snapshot);
    let Some(live) = ctx.component(component_id) else {
        return Err(SendReason::StaleTarget);
    };
    if live.button_type != 6 {
        return Err(SendReason::InvalidAction);
    }
    if live.client_code > 0 {
        return Err(SendReason::ClientSideOnly);
    }
    if !component_visible(live, snapshot) || !ancestor_chain_resolves(&ctx, live, snapshot) {
        return Err(SendReason::ComponentNotVisible);
    }
    Ok(live.component_id)
}

/// Whether a snapshot loc is the booth candidate the caller selected: exact
/// tile and id, optional definition name, and the requested action label.
fn booth_candidate_matches(
    loc: &LocView,
    target: WorldTile,
    expected_id: i32,
    expected_name: Option<&str>,
    expected_action: &str,
) -> bool {
    loc.tile == target
        && loc.id == expected_id
        && expected_name.is_none_or(|name| loc_name_is(loc, name))
        && loc_has_action(loc, expected_action)
}

/// Resolve the selected booth loc: the player tile and plane, the exact
/// candidate loc, and the approach check from the player's tile.
fn booth_target<'a>(
    snapshot: &'a GameSnapshot,
    target: WorldTile,
    expected_id: i32,
    expected_name: Option<&str>,
    expected_action: &str,
) -> Result<&'a LocView, SendReason> {
    let Some((px, pz, level)) = snapshot.tile() else {
        return Err(SendReason::OffScene);
    };
    if target.level != level {
        return Err(SendReason::OffScene);
    }
    let Some(loc) = snapshot.locs().iter().find(|loc| {
        booth_candidate_matches(loc, target, expected_id, expected_name, expected_action)
    }) else {
        return Err(SendReason::StaleTarget);
    };
    let here = WorldTile {
        x: px,
        z: pz,
        level,
    };
    if crate::query::loc_approach::can_operate_from(loc, snapshot.scene(), here) != Some(true) {
        return Err(SendReason::Unreachable);
    }
    Ok(loc)
}

impl<'a> Interactions<'a> {
    /// Press a generic component button through its `button_type`.
    pub fn press<'t>(&mut self, widget: &WidgetView) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let (component_id, button_type) = match press_gate(snapshot, widget.component_id) {
            Ok(pair) => pair,
            Err(reason) => return refuse(snapshot, reason),
        };
        self.dispatch(
            WireCommand::Button {
                component_id,
                button_type,
            },
            snapshot.tick() as u64,
        )
    }

    /// Press a server `IF_BUTTON` component exactly, independent of the
    /// component's generic `button_type`. Some content interfaces label
    /// their controls as toggles/selectors while their server script still
    /// listens for `IF_BUTTON` (Duel Arena rules and accept controls).
    pub fn if_button<'t>(&mut self, widget: &WidgetView) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let ctx = ReadContext::new(snapshot);
        let Some(live) = ctx.component(widget.component_id) else {
            return refuse(snapshot, SendReason::StaleTarget);
        };
        if live.client_code > 0 {
            return refuse(snapshot, SendReason::ClientSideOnly);
        }
        if !component_visible(live, snapshot) {
            return refuse(snapshot, SendReason::ComponentNotVisible);
        }
        self.dispatch(
            WireCommand::Button {
                component_id: live.component_id,
                button_type: 1,
            },
            snapshot.tick() as u64,
        )
    }

    /// Drag one row of the open bank's withdraw grid to `target_slot`
    /// (`INV_BUTTOND`). The row must be the exact posted bank row and the
    /// target a slot of that grid.
    pub fn drag_bank_item<'t>(
        &mut self,
        item: &ItemView,
        target_slot: i32,
        insert: bool,
    ) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let component_id = snapshot.bank_component_id();
        if component_id < 0 || item.component_id != component_id {
            return refuse(snapshot, SendReason::StaleTarget);
        }
        let live = snapshot
            .bank()
            .iter()
            .any(|row| row.def.id == item.def.id && row.slot == item.slot);
        if !live {
            return refuse(snapshot, SendReason::StaleTarget);
        }
        if !(0..snapshot.bank_size()).contains(&target_slot) || item.slot == target_slot {
            return refuse(snapshot, SendReason::InvalidAction);
        }
        self.dispatch(
            WireCommand::Drag {
                component_id,
                slot: item.slot,
                target_slot,
                insert,
            },
            snapshot.tick() as u64,
        )
    }

    /// Resume the chat continuation, or a currently visible pause component.
    pub fn continue_dialog<'t>(&mut self, component_id: Option<i32>) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let component_id = match component_id {
            Some(component_id) => match pause_component_id(snapshot, component_id) {
                Ok(id) => id,
                Err(reason) => return refuse(snapshot, reason),
            },
            None => {
                let component_id = snapshot.chat_continue_component_id();
                if component_id == -1 {
                    return refuse(snapshot, SendReason::NoContinue);
                }
                component_id
            }
        };
        self.dispatch(
            WireCommand::Continue { component_id },
            snapshot.tick() as u64,
        )
    }

    /// Send a bounded public message through the normal encrypted packet
    /// driver. The client protocol builder rejects text it cannot pack.
    pub fn say_public<'t>(&mut self, text: &str) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if !snapshot.attached() {
            return refuse(snapshot, SendReason::NotAttached);
        }
        let message: String = text.trim().chars().take(80).collect();
        if message.is_empty() {
            return refuse(snapshot, SendReason::InvalidAction);
        }
        self.dispatch(
            WireCommand::PublicMessage { text: message },
            snapshot.tick() as u64,
        )
    }

    /// Open the nearest scene loc whose actions include `Use-quickly` on
    /// the player's plane. None → fail closed. Never a Banker Talk-to/Bank.
    pub fn open_nearest_booth(&mut self) -> SendResult<'a> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let Some((px, pz, level)) = snapshot.tile() else {
            return refuse(snapshot, SendReason::StaleTarget);
        };
        let mut nearest = None;
        let mut nearest_distance = i32::MAX;
        let mut ready = None;
        for loc in snapshot.locs().iter().filter(|loc| {
            loc.tile.level == level && loc_has_action(loc, crate::domain::BANK_QUICK_ACTION)
        }) {
            let distance = (loc.tile.x - px).abs().max((loc.tile.z - pz).abs());
            if distance < nearest_distance {
                nearest_distance = distance;
                nearest = Some(loc);
                ready = None;
            }
            if distance == nearest_distance
                && ready.is_none()
                && crate::query::loc_approach::can_operate_from(
                    loc,
                    snapshot.scene(),
                    WorldTile {
                        x: px,
                        z: pz,
                        level,
                    },
                ) == Some(true)
            {
                ready = Some(loc);
            }
        }
        let Some(loc) = ready.or(nearest) else {
            return refuse(snapshot, SendReason::StaleTarget);
        };
        self.open_booth_at(loc.tile, loc.id)
    }

    /// Open the exact same-plane `Use-quickly` booth identity selected by
    /// the script snapshot. If it vanished or changed actions, refuse rather
    /// than retargeting to whichever booth is nearest at dispatch time.
    pub fn open_booth_at(&mut self, target: WorldTile, expected_id: i32) -> SendResult<'a> {
        self.open_booth_at_matching(target, expected_id, None, crate::domain::BANK_QUICK_ACTION)
    }

    /// Open one exact snapshot-selected loc only when its definition name and
    /// requested operation still match. Named bank access never falls back to
    /// another loc or to `Use-quickly` when the requested operation vanished.
    pub fn open_named_booth_at(
        &mut self,
        target: WorldTile,
        expected_id: i32,
        expected_name: &str,
        expected_action: &str,
    ) -> SendResult<'a> {
        self.open_booth_at_matching(target, expected_id, Some(expected_name), expected_action)
    }

    fn open_booth_at_matching(
        &mut self,
        target: WorldTile,
        expected_id: i32,
        expected_name: Option<&str>,
        expected_action: &str,
    ) -> SendResult<'a> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let loc = match booth_target(
            snapshot,
            target,
            expected_id,
            expected_name,
            expected_action,
        ) {
            Ok(loc) => loc,
            Err(reason) => return refuse(snapshot, reason),
        };
        let Some(op) = operation_of(&OpTarget::Loc(loc), expected_action) else {
            return refuse(snapshot, SendReason::InvalidAction);
        };
        self.interact(OpTarget::Loc(loc), ActionSpec::Operation(op))
    }

    /// Answer the chat modal's `option`-th choice button (1-based). Refuses
    /// with `NoChoice` when no such choice is up, `StaleTarget` when the live
    /// component is gone, and the same visibility/pressability checks as
    /// [`Self::press`].
    pub fn answer_choice<'t>(&mut self, option: i32) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let Some(choice) = snapshot.chat_options().get((option - 1) as usize) else {
            return refuse(snapshot, SendReason::NoChoice);
        };
        let (component_id, button_type) = match press_gate(snapshot, choice.component_id) {
            Ok(pair) => pair,
            Err(reason) => return refuse(snapshot, reason),
        };
        self.dispatch(
            WireCommand::Button {
                component_id,
                button_type,
            },
            snapshot.tick() as u64,
        )
    }
}
