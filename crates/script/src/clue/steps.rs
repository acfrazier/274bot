//! The clue machine's `Steady` steps and the collect loop: search, dig, walk,
//! the posted-npc verb, and the loot tick after a casket.

use super::*;

impl ClueRuntime {
    /// The non-casket `Steady` arms in code order: search, trio acquire,
    /// guarded encounter, duel crossing, dig, talk, key-keeper hunt. A latched
    /// puzzle step falls through to its talk arm here.
    pub(super) fn steady(
        &mut self,
        row: &TrailMembershipRow,
        input: &Value,
        pages: &dyn Pages,
        selected: Option<&SelectedGameData>,
        combat: Option<&Outcome>,
    ) -> Value {
        // The duel crossing precedes every other arm: a selected duel clue
        // waits for the crossing before its own dig.
        if let Some(step) = duel_travel(row, input) {
            return step;
        }
        // The Entrana strip precedes every `Steady` arm and the walk this row
        // would otherwise make. Its selected coordinate chooses the box row;
        // the selected item categories choose the restricted inventory and
        // worn rows before search, dig, talk, or walking.
        if let Some(step) = self.strip(row, pages, selected) {
            return step;
        }
        if let Some(step) = self.search_step(row, pages) {
            return step;
        }
        if let Some(step) = self.trio_step(row, pages, selected) {
            return step;
        }
        self.steady_arms(row, input, pages, selected, combat)
    }

    /// The arms after the strip, search and trio checks: guarded encounter,
    /// duel dig, dig, talk, and the key-keeper hunt.
    fn steady_arms(
        &mut self,
        row: &TrailMembershipRow,
        input: &Value,
        pages: &dyn Pages,
        selected: Option<&SelectedGameData>,
        combat: Option<&Outcome>,
    ) -> Value {
        if let Some(tile) = guarded_tile(row) {
            return self.guarded(row, tile, input, pages, selected, combat);
        }
        if row.id == DUEL_CLUE_ID {
            return self.dig(DUEL_CLUE_TILE, pages);
        }
        if let Some(tile) = dig_tile(row) {
            return self.dig(tile, pages);
        }
        if let Some(talk) = talk_step(selected, row.id) {
            return self.talk(talk, pages, selected);
        }
        self.keys(row, input, pages, selected, combat)
    }

    /// The search arm: a search membership walks to its tile, then picks.
    fn search_step(&mut self, row: &TrailMembershipRow, pages: &dyn Pages) -> Option<Value> {
        search_tile(row)?;
        Some(self.search(row, pages))
    }

    /// The trio arm: a row that needs the coordinate trio acquires it while the
    /// trio plan holds.
    fn trio_step(
        &mut self,
        row: &TrailMembershipRow,
        pages: &dyn Pages,
        selected: Option<&SelectedGameData>,
    ) -> Option<Value> {
        if !needs_trio(row) {
            return None;
        }
        let (givers, tool) = trio_plan(selected, pages)?;
        Some(self.acquire(&givers, tool, pages))
    }
}

/// The duel-crossing travel step for the duel clue until the crossing is posted.
fn duel_travel(row: &TrailMembershipRow, input: &Value) -> Option<Value> {
    if row.id == DUEL_CLUE_ID && input.get("duel_crossed").and_then(Value::as_bool) != Some(true) {
        return Some(json!({
            "kind": "duel-travel",
            "x": DUEL_CLUE_TILE.x,
            "z": DUEL_CLUE_TILE.z,
            "level": DUEL_CLUE_TILE.level,
            "radius": ARRIVE_RADIUS,
        }));
    }
    None
}

impl ClueRuntime {
    /// Search membership: walk to the decoded tile, then dispatch the picker
    /// from this pass's posted scene.
    pub(super) fn search(&mut self, row: &TrailMembershipRow, pages: &dyn Pages) -> Value {
        let Some(tile) = search_tile(row) else {
            // Not a search membership.
            return self.emit("wait");
        };
        let Some(here) = pages.here() else {
            // No posted tile: no arrival claim, so wait.
            return self.emit("wait");
        };
        let pick = pick_loc(pages, tile);
        if let Some(pick) = pick
            .as_ref()
            .filter(|pick| pick.can_operate_here == Some(false))
        {
            return self.walk(pick.tile, Some(pick.id));
        }
        if !pick
            .as_ref()
            .is_some_and(|pick| pick.can_operate_here == Some(true))
            && (here.level != tile.level || chebyshev(here, tile) > i64::from(ARRIVE_RADIUS))
        {
            return self.walk(tile, None);
        }
        match pick {
            Some(pick) => json!({
                "kind": "loc",
                "token": self.token,
                "x": pick.tile.x,
                "z": pick.tile.z,
                "level": pick.tile.level,
                "action": pick.action,
                // The posted scene id the host matches; a stale one is refused.
                "id": pick.id,
            }),
            // Nothing to search yet: wait, keep the token, re-pick next call.
            None => self.emit("wait"),
        }
    }

    /// Dig membership: walk to the decoded tile, then Dig with the held Spade.
    /// Arrived without a posted Spade is `supplies-needed`, token live.
    pub(super) fn dig(&mut self, tile: Tile, pages: &dyn Pages) -> Value {
        match arrival(tile, pages) {
            Arrival::Unknown => self.emit("wait"),
            Arrival::Walking => self.walk(tile, None),
            Arrival::Arrived if spade_posted(pages) => self.dig_verb(),
            Arrival::Arrived => self.emit(SUPPLIES_NEEDED),
        }
    }

    /// The shared arrival walk; native Sherlock may attach a loc id to route
    /// to a legal stand.
    pub(super) fn walk(&mut self, tile: Tile, loc_id: Option<i32>) -> Value {
        self.walk_dest = Some(tile);
        let mut step = json!({
            "kind": "walk-near",
            "token": self.token,
            "x": tile.x,
            "z": tile.z,
            "level": tile.level,
            "radius": ARRIVE_RADIUS,
        });
        if let Some(loc_id) = loc_id {
            step["loc_id"] = json!(loc_id);
        }
        step
    }

    /// The landed held Dig: the selected Spade display the host resolves by
    /// first name match, and the frozen action, with no row id and no tile.
    pub(super) fn dig_verb(&self) -> Value {
        json!({
            "kind": "held",
            "token": self.token,
            "name": SPADE_NAME,
            "action": DIG,
        })
    }

    /// The posted-npc verb: posted name, action and scene index; no row id,
    /// alias or tile.
    pub(super) fn npc_verb(&self, pick: &TalkPick<'_>) -> Value {
        json!({
            "kind": "npc",
            "token": self.token,
            "name": pick.name,
            "action": pick.action,
            "index": pick.index,
        })
    }

    /// One Collecting tick: one loot verb per call. Precedence: logged finish,
    /// settled Take, main modal close, same-tile Take, then pack-full Drop.
    pub(super) fn collect(
        &mut self,
        selected: Option<&SelectedGameData>,
        pages: &dyn Pages,
    ) -> Value {
        if self.full_no_food {
            // The warning was the last word: run the completion exit.
            return self.finish(selected, pages);
        }
        if let Some(step) = self.settled_take_log(pages) {
            return step;
        }
        // An open main modal (-1 or absent means closed) is closed.
        if pages.main_modal_id().is_some_and(|id| id != -1) {
            return self.emit("close-modal");
        }
        self.loot(selected, pages)
    }

    /// The settled Take as its log line, once its ground row has left.
    fn settled_take_log(&mut self, pages: &dyn Pages) -> Option<Value> {
        let take = self.settled_take(pages)?;
        Some(json!({
            "kind": "callback.log",
            "token": self.token,
            "message": took_line(&take),
        }))
    }

    /// The loot arms of a collect tick: take the ground row when the pack has
    /// room, otherwise drop one food row to make room for it.
    fn loot(&mut self, selected: Option<&SelectedGameData>, pages: &dyn Pages) -> Value {
        let Some(here) = pages.here() else {
            // No posted tile: nothing to take this call.
            return self.empty(selected, pages);
        };
        let Some(drop) = pick_ground(pages, here, &self.discarded) else {
            return self.empty(selected, pages);
        };
        // A page that posted no `inv_size` waits; the client's 28 is not
        // invented.
        let Some(size) = pages.inv_size() else {
            return self.emit("wait");
        };
        if occupied(pages) < i64::from(size) {
            return self.take(&drop);
        }
        self.make_room_drop(selected, pages, drop.name)
    }

    /// The pack-full pick: one posted food row is dropped per call, or the frozen
    /// warning is logged and the next call finishes.
    fn make_room_drop(
        &mut self,
        selected: Option<&SelectedGameData>,
        pages: &dyn Pages,
        ground_name: &str,
    ) -> Value {
        let Some((id, name)) = drop_row(selected, pages, self.hard()) else {
            // Frozen pack-full warning; the next call finishes.
            self.full_no_food = true;
            return json!({
                "kind": "callback.log",
                "token": self.token,
                "message": pack_full_warning(ground_name, self.hard()),
            });
        };
        // One Drop per call; the id joins `discarded`.
        self.discarded.push(id);
        json!({
            "kind": "held",
            "token": self.token,
            "name": name,
            "action": DROP,
        })
    }

    /// Nothing to close or take: wait out the reward window, then finish.
    pub(super) fn empty(
        &mut self,
        selected: Option<&SelectedGameData>,
        pages: &dyn Pages,
    ) -> Value {
        if self.clock.bound_reached() {
            return self.finish(selected, pages);
        }
        self.emit("wait")
    }

    /// The dispatched Take, once its ground row leaves; a posted row is not
    /// settled.
    pub(super) fn settled_take(&mut self, pages: &dyn Pages) -> Option<String> {
        let take = self.pending_take.take()?;
        if ground_posted(pages, take.id) {
            self.pending_take = Some(take);
            return None;
        }
        Some(take.name)
    }

    /// Dispatch the Take and remember it; the next page says whether it left.
    pub(super) fn take(&mut self, row: &Ground<'_>) -> Value {
        self.pending_take = Some(Take {
            id: row.id,
            name: row.name.to_string(),
        });
        json!({
            "kind": "obj",
            "token": self.token,
            "x": row.tile.x,
            "z": row.tile.z,
            "level": row.tile.level,
            "id": row.id,
            "name": row.name,
            "action": TAKE,
        })
    }
}
