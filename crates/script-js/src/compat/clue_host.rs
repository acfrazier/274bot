//! The isolate side of [`script::clue`]: one call's echo payload over the
//! isolate's posted scene, lent to the clue machine as its
//! [`script::clue::scene::Pages`] lens.
//!
//! A page the caller echoed itself is read from the echo; every page the echo
//! omits is read from the isolate scene's latest post, exactly the merge the
//! old per-call hydration performed — without materializing it. The row scans
//! below borrow the echo's JSON rows and the scene's interned rows and hand
//! the machine borrowed views, so one machine pass allocates nothing: the
//! per-tick page copy the hydration used to build is gone.
//!
//! The scene borrow is held for the duration of one dispatch call. Posts and
//! resets happen on the pump between calls, never inside one, and every other
//! scene reader in a call (`duel`'s steppers, the walk tables) borrows the same
//! thread-local immutably, so the merged lens never meets a writer.

use crate::scene::observed::{self, EntityRow, ItemRow, Lens, SceneRow};
use api::game_data::SelectedGameData;
use script::clue::scene::{
    network_tile, Actions, BoardPage, BoothApproach, BoothRef, GroundRef, ItemRef, LocRef, NpcRef,
    Pages, StockRef, Tile,
};
use script::native::death::DeathLatch;
use serde_json::Value;
use std::ops::ControlFlow;

/// One echoed integer field. A missing, null or non-integer field is `None`:
/// the machine never rounds a posted value into the number it wants.
fn i32_of(value: &Value) -> Option<i32> {
    i32::try_from(value.as_i64()?).ok()
}

/// One echoed integer field of a page row.
fn posted_i32(row: &Value, key: &str) -> Option<i32> {
    row.get(key).and_then(i32_of)
}

/// One echoed `{ x, z, level }` value — the caller's `here` tile or one echoed
/// row. A missing, null, or malformed object is not a tile.
fn posted_tile(value: &Value) -> Option<Tile> {
    Some(Tile {
        x: i32_of(value.get("x")?)?,
        z: i32_of(value.get("z")?)?,
        level: i32_of(value.get("level")?)?,
    })
}

/// One echoed row's posted action labels. A missing or non-array `actions`
/// scans nothing, the way the landed readers match nothing.
fn posted_actions(row: &Value) -> Actions<'_> {
    row.get("actions")
        .and_then(Value::as_array)
        .map_or(Actions::None, |labels| Actions::Posted(labels))
}

/// One call's pages: the caller's echo over the isolate's posted scene. Every
/// getter reads the echo first and the scene's latest post second; the
/// hitpoints and chat-death reads use the login page set the shared death
/// latch always read.
struct EchoPages<'a> {
    input: &'a Value,
    latest: Lens<'a>,
    login: Lens<'a>,
}

impl EchoPages<'_> {
    /// The echoed npc row's network path head: the private `_nx`/`_nz` facts
    /// when the row posted them — never falling back to rendered coordinates —
    /// else the shared typed scene row the row's own index names.
    fn echo_network_tile(&self, row: &Value) -> Option<Tile> {
        let index = posted_i32(row, "index")?;
        if row.get("_nx").is_some() || row.get("_nz").is_some() {
            return network_tile(
                posted_i32(row, "_nx")?,
                posted_i32(row, "_nz")?,
                posted_i32(row, "level")?,
                posted_i32(row, "size")?,
            );
        }
        let tile = self
            .login
            .npcs()?
            .iter()
            .find(|candidate| candidate.index == index)?
            .network_tile()?;
        Some(Tile {
            x: tile.x,
            z: tile.z,
            level: tile.level,
        })
    }

    /// The echo's borrowed view of one echoed npc row.
    fn echo_npc<'a>(&self, row: &'a Value) -> NpcRef<'a> {
        NpcRef {
            index: posted_i32(row, "index"),
            id: posted_i32(row, "id"),
            name: row.get("name").and_then(Value::as_str),
            level: posted_i32(row, "level"),
            network: self.echo_network_tile(row),
            actions: posted_actions(row),
            target_kind: posted_i32(row, "target_kind"),
            target_index: posted_i32(row, "target_index"),
        }
    }

    /// The lens's borrowed view of one interned npc row.
    fn scene_npc<'a>(&self, row: &'a EntityRow) -> NpcRef<'a> {
        let network = row.network_tile().map(|tile| Tile {
            x: tile.x,
            z: tile.z,
            level: tile.level,
        });
        NpcRef {
            index: Some(row.index),
            id: Some(row.id),
            name: row.name.as_deref(),
            level: Some(row.level),
            network,
            actions: Actions::Interned(row.actions.as_ref()),
            target_kind: Some(row.target_kind),
            target_index: Some(row.target_index),
        }
    }

    /// The echo's borrowed view of one echoed loc or ground row.
    fn echo_tile_row<'a>(&self, row: &'a Value) -> (Option<i32>, Option<Tile>, Actions<'a>) {
        (posted_i32(row, "id"), posted_tile(row), posted_actions(row))
    }

    /// The lens's borrowed view of one interned loc row.
    fn scene_loc<'a>(&self, row: &'a SceneRow) -> LocRef<'a> {
        LocRef {
            id: Some(row.id),
            tile: Some(Tile {
                x: row.x,
                z: row.z,
                level: row.level,
            }),
            actions: Actions::Interned(row.actions.as_ref()),
            // The isolate scene's loc page carries no approach projection.
            can_operate_here: None,
        }
    }

    /// The lens's borrowed view of one interned ground row.
    fn scene_ground<'a>(&self, row: &'a SceneRow) -> GroundRef<'a> {
        GroundRef {
            id: Some(row.id),
            name: row.name.as_deref(),
            tile: Some(Tile {
                x: row.x,
                z: row.z,
                level: row.level,
            }),
            actions: Actions::Interned(row.actions.as_ref()),
        }
    }

    /// The lens's borrowed view of one interned pack or worn row.
    fn scene_item<'a>(&self, row: &'a ItemRow) -> ItemRef<'a> {
        ItemRef {
            id: Some(row.id),
            name: row.name.as_deref(),
            count: Some(row.count),
        }
    }

    /// The lens's borrowed view of one interned shop stock row.
    fn scene_stock<'a>(&self, row: &'a ItemRow) -> StockRef<'a> {
        StockRef {
            id: Some(row.id),
            name: row.name.as_deref(),
            slot: row.slot,
            component: row.component_id,
        }
    }
}

impl Pages for EchoPages<'_> {
    fn here(&self) -> Option<Tile> {
        match self.input.get("here") {
            Some(echo) => posted_tile(echo),
            None => self.latest.here().map(|tile| Tile {
                x: tile.x,
                z: tile.z,
                level: tile.level,
            }),
        }
    }

    fn hold(&self) -> bool {
        match self.input.get("hold").and_then(Value::as_bool) {
            Some(echo) => echo,
            None => self.latest.hold().unwrap_or(false) || self.latest.ours().unwrap_or(false),
        }
    }

    fn inv_size(&self) -> Option<i32> {
        match self.input.get("inv_size") {
            Some(echo) => i32_of(echo),
            None => self.latest.inv_size(),
        }
    }

    fn self_slot(&self) -> Option<i32> {
        match self.input.get("self_slot") {
            Some(echo) => i32_of(echo),
            None => self.latest.self_slot(),
        }
    }

    fn main_modal_id(&self) -> Option<i32> {
        match self.input.get("main_modal_id") {
            Some(echo) => i32_of(echo),
            None => self.latest.main_modal_id(),
        }
    }

    fn chat_modal_id(&self) -> Option<i32> {
        match self.input.get("chat_modal_id") {
            Some(echo) => i32_of(echo),
            None => self.latest.chat_modal_id(),
        }
    }

    fn chat_continue(&self) -> Option<bool> {
        match self.input.get("chat_continue") {
            Some(echo) => echo.as_bool(),
            None => self.latest.chat_continue(),
        }
    }

    fn count_dialog_open(&self) -> Option<bool> {
        match self.input.get("count_dialog_open") {
            Some(echo) => echo.as_bool(),
            None => self.latest.count_dialog_open(),
        }
    }

    fn bank_open(&self) -> Option<bool> {
        match self.input.get("bank_open") {
            Some(echo) => echo.as_bool(),
            None => self.latest.bank_open(),
        }
    }

    fn shop_open(&self) -> Option<bool> {
        match self.input.get("shop_open") {
            Some(echo) => echo.as_bool(),
            None => self.latest.shop_open(),
        }
    }

    fn hitpoints_zero(&self) -> bool {
        self.login
            .stats()
            .and_then(|skills| skills.hitpoints)
            .is_some_and(|hitpoints| hitpoints.effective <= 0)
    }

    fn nearest_booth(&self) -> Option<BoothRef<'_>> {
        if let Some(row) = self.input.get("nearest_booth") {
            let approach = row.get("approach");
            return Some(BoothRef {
                x: posted_i32(row, "x")?,
                z: posted_i32(row, "z")?,
                level: posted_i32(row, "level")?,
                id: posted_i32(row, "id")?,
                name: row.get("name").and_then(Value::as_str),
                action: row.get("op").and_then(Value::as_str),
                approach_present: approach.is_some(),
                approach: approach.and_then(|facts| {
                    Some(BoothApproach {
                        can_operate: facts.get("can_operate")?.as_bool()?,
                        dest: facts.get("dest").and_then(posted_tile),
                    })
                }),
            });
        }
        let booth = self.latest.nearest_booth()?;
        Some(BoothRef {
            x: booth.tile.x,
            z: booth.tile.z,
            level: booth.tile.level,
            id: booth.id,
            name: booth.name.as_deref(),
            action: booth.op.as_deref(),
            // The isolate scene's booth page carries no approach projection.
            approach_present: false,
            approach: None,
        })
    }

    fn puzzle_board(&self) -> Option<BoardPage> {
        if let Some(page) = self.input.get("puzzle_board") {
            return Some(BoardPage {
                component_id: page.get("component_id").and_then(i32_of)?,
                size: page.get("size").and_then(i32_of)?,
                generation: self
                    .input
                    .get("puzzle_board_generation")
                    .and_then(Value::as_u64),
            });
        }
        let page = self.latest.puzzle_board()?;
        Some(BoardPage {
            component_id: page.component_id,
            size: page.size,
            generation: Some(page.generation),
        })
    }

    fn has_held(&self) -> bool {
        self.input.get("held").and_then(Value::as_array).is_some() || self.latest.inv().is_some()
    }

    fn has_npcs(&self) -> bool {
        self.input.get("npcs").and_then(Value::as_array).is_some() || self.latest.npcs().is_some()
    }

    fn has_locs(&self) -> bool {
        self.input.get("locs").and_then(Value::as_array).is_some() || self.latest.locs().is_some()
    }

    fn has_ground(&self) -> bool {
        self.input.get("ground").and_then(Value::as_array).is_some()
            || self.latest.ground().is_some()
    }

    fn has_inv(&self) -> bool {
        self.input.get("inv").and_then(Value::as_array).is_some() || self.latest.inv().is_some()
    }

    fn has_worn(&self) -> bool {
        self.input
            .get("equipment")
            .and_then(Value::as_array)
            .is_some()
            || self.latest.equipment().is_some()
    }

    fn has_chat_options(&self) -> bool {
        self.input
            .get("chat_options")
            .and_then(Value::as_array)
            .is_some()
            || self.latest.chat_options().is_some()
    }

    fn has_shop_stock(&self) -> bool {
        self.input
            .get("shop_stock")
            .and_then(Value::as_array)
            .is_some()
            || self.latest.shop_stock().is_some()
    }

    fn has_missing_carry(&self) -> bool {
        self.input
            .get("walk_missing_carry")
            .and_then(Value::as_array)
            .is_some()
            || self.latest.walk_missing_carry().is_some()
    }

    fn for_each_held(&self, f: &mut dyn FnMut(i32, i32) -> ControlFlow<()>) {
        if let Some(rows) = self.input.get("held").and_then(Value::as_array) {
            for row in rows {
                // A missing, non-array, or malformed entry is skipped the same
                // way a row that is not an `i32` pair cannot be held.
                let Some(pair) = row.as_array() else {
                    continue;
                };
                let (Some(id), Some(count)) =
                    (pair.first().and_then(i32_of), pair.get(1).and_then(i32_of))
                else {
                    continue;
                };
                if f(id, count).is_break() {
                    return;
                }
            }
            return;
        }
        if let Some(rows) = self.latest.inv() {
            for row in rows {
                if f(row.id, row.count).is_break() {
                    return;
                }
            }
        }
    }

    fn for_each_npc<'a>(&'a self, f: &mut dyn FnMut(NpcRef<'a>) -> ControlFlow<()>) {
        if let Some(rows) = self.input.get("npcs").and_then(Value::as_array) {
            for row in rows {
                if f(self.echo_npc(row)).is_break() {
                    return;
                }
            }
            return;
        }
        if let Some(rows) = self.latest.npcs() {
            for row in rows {
                if f(self.scene_npc(row)).is_break() {
                    return;
                }
            }
        }
    }

    fn for_each_loc<'a>(&'a self, f: &mut dyn FnMut(LocRef<'a>) -> ControlFlow<()>) {
        if let Some(rows) = self.input.get("locs").and_then(Value::as_array) {
            for row in rows {
                let (id, tile, actions) = self.echo_tile_row(row);
                if f(LocRef {
                    id,
                    tile,
                    actions,
                    can_operate_here: row.get("can_operate_here").and_then(Value::as_bool),
                })
                .is_break()
                {
                    return;
                }
            }
            return;
        }
        if let Some(rows) = self.latest.locs() {
            for row in rows {
                if f(self.scene_loc(row)).is_break() {
                    return;
                }
            }
        }
    }

    fn for_each_ground<'a>(&'a self, f: &mut dyn FnMut(GroundRef<'a>) -> ControlFlow<()>) {
        if let Some(rows) = self.input.get("ground").and_then(Value::as_array) {
            for row in rows {
                let (id, tile, actions) = self.echo_tile_row(row);
                if f(GroundRef {
                    id,
                    name: row.get("name").and_then(Value::as_str),
                    tile,
                    actions,
                })
                .is_break()
                {
                    return;
                }
            }
            return;
        }
        if let Some(rows) = self.latest.ground() {
            for row in rows {
                if f(self.scene_ground(row)).is_break() {
                    return;
                }
            }
        }
    }

    fn for_each_inv<'a>(&'a self, f: &mut dyn FnMut(ItemRef<'a>) -> ControlFlow<()>) {
        if let Some(rows) = self.input.get("inv").and_then(Value::as_array) {
            for row in rows {
                if f(ItemRef {
                    id: posted_i32(row, "id"),
                    name: row.get("name").and_then(Value::as_str),
                    count: posted_i32(row, "count"),
                })
                .is_break()
                {
                    return;
                }
            }
            return;
        }
        if let Some(rows) = self.latest.inv() {
            for row in rows {
                if f(self.scene_item(row)).is_break() {
                    return;
                }
            }
        }
    }

    fn for_each_worn<'a>(&'a self, f: &mut dyn FnMut(ItemRef<'a>) -> ControlFlow<()>) {
        if let Some(rows) = self.input.get("equipment").and_then(Value::as_array) {
            for row in rows {
                if f(ItemRef {
                    id: posted_i32(row, "id"),
                    name: row.get("name").and_then(Value::as_str),
                    count: posted_i32(row, "count"),
                })
                .is_break()
                {
                    return;
                }
            }
            return;
        }
        if let Some(rows) = self.latest.equipment() {
            for row in rows {
                if f(self.scene_item(row)).is_break() {
                    return;
                }
            }
        }
    }

    fn for_each_chat_option<'a>(
        &'a self,
        f: &mut dyn FnMut(Option<i32>, &'a str) -> ControlFlow<()>,
    ) {
        if let Some(rows) = self.input.get("chat_options").and_then(Value::as_array) {
            for row in rows {
                let Some(text) = row.get("text").and_then(Value::as_str) else {
                    continue;
                };
                if f(row.get("option").and_then(i32_of), text).is_break() {
                    return;
                }
            }
            return;
        }
        if let Some(rows) = self.latest.chat_options() {
            for (index, text) in rows.iter().enumerate() {
                if f(Some(index as i32 + 1), text).is_break() {
                    return;
                }
            }
        }
    }

    fn for_each_shop_stock<'a>(&'a self, f: &mut dyn FnMut(StockRef<'a>) -> ControlFlow<()>) {
        if let Some(rows) = self.input.get("shop_stock").and_then(Value::as_array) {
            for row in rows {
                if f(StockRef {
                    id: posted_i32(row, "id"),
                    name: row.get("name").and_then(Value::as_str),
                    slot: posted_i32(row, "slot"),
                    component: posted_i32(row, "component"),
                })
                .is_break()
                {
                    return;
                }
            }
            return;
        }
        if let Some(rows) = self.latest.shop_stock() {
            for row in rows {
                if f(self.scene_stock(row)).is_break() {
                    return;
                }
            }
        }
    }

    fn for_each_missing_carry(&self, f: &mut dyn FnMut(i32, i32) -> ControlFlow<()>) {
        if let Some(rows) = self
            .input
            .get("walk_missing_carry")
            .and_then(Value::as_array)
        {
            for row in rows {
                let (Some(id), Some(count)) = (posted_i32(row, "id"), posted_i32(row, "count"))
                else {
                    continue;
                };
                if f(id, count).is_break() {
                    return;
                }
            }
            return;
        }
        if let Some(rows) = self.latest.walk_missing_carry() {
            for row in rows {
                if f(row.id, row.count).is_break() {
                    return;
                }
            }
        }
    }

    fn for_each_puzzle_piece(&self, f: &mut dyn FnMut(i32, i32) -> ControlFlow<()>) {
        if let Some(rows) = self
            .input
            .get("puzzle_board")
            .and_then(|page| page.get("items"))
            .and_then(Value::as_array)
        {
            for row in rows {
                // A row without a posted slot or id is not a piece this page
                // carries: it is skipped, never guessed at.
                let (Some(slot), Some(id)) = (
                    row.get("slot").and_then(i32_of),
                    row.get("id").and_then(i32_of),
                ) else {
                    continue;
                };
                if f(slot, id).is_break() {
                    return;
                }
            }
            return;
        }
        if let Some(page) = self.latest.puzzle_board() {
            for piece in &page.items {
                if f(piece.slot, piece.id).is_break() {
                    return;
                }
            }
        }
    }

    fn observe_chat_death(&self, latch: &mut DeathLatch) -> bool {
        let Some(lines) = self.login.chat_lines() else {
            return false;
        };
        latch.observe_lines(|| lines.iter().map(|line| (line.seq, line.text.as_ref())))
    }
}

/// The isolate's clue dispatch: lend this call's echo payload over the posted
/// scene to the machine as its pages, and run the call.
pub(crate) fn dispatch(selected: Option<&SelectedGameData>, input: &Value) -> Value {
    observed::with(|scene| {
        let pages = EchoPages {
            input,
            latest: scene.latest(),
            login: scene.since_login(),
        };
        script::clue::dispatch(selected, input, &pages)
    })
}
