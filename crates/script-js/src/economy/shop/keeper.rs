//! The keeper `Shop.open` trades with: the posted NPC rows named like the
//! keeper, offered to the shared chooser ([`shop_open::choose_keeper`]).
//! The live lookup runs only when a decision needs it (a Trade or a walk),
//! not on every waiting tick.

use crate::economy::scene::Pages;
use crate::economy::{with_scene, Host};
use crate::hunt::scene::{network_distance, NpcRef, Tile};
use crate::travel::with_reach_view;
use api::query::ReachQueryView;
use api::WorldTile;
use script::reach_rules::flood;
use script::shop_open::{self, Keeper};
use std::ops::ControlFlow;

/// One posted NPC row named like the keeper, kept for the chooser.
struct KeeperRow {
    name: String,
    action: Option<String>,
    index: i32,
    tile: WorldTile,
    size: i32,
    distance: i32,
}

impl KeeperRow {
    /// Frozen `Shop.open` presses the `Trade` op. The footprint is the
    /// network tile and size, the tile the client's `tryMove` routes to
    /// (`client.rs:3988-3998`).
    fn of(npc: NpcRef<'_>, here: Tile) -> Option<Self> {
        let tile = npc.network_tile()?;
        Some(Self {
            name: npc.name.to_string(),
            action: trade_op(npc.actions).map(str::to_string),
            index: npc.index,
            tile: tile.world(),
            size: npc.size,
            distance: network_distance(here, tile),
        })
    }

    fn candidate(&self) -> shop_open::Candidate<'_> {
        shop_open::Candidate::new(
            &self.name,
            self.action.as_deref(),
            self.index,
            self.tile,
            self.size,
            self.distance,
        )
    }
}

fn trade_op(actions: &[std::rc::Rc<str>]) -> Option<&str> {
    actions
        .iter()
        .map(|op| &**op)
        .find(|op| op.eq_ignore_ascii_case("trade"))
}

/// The player's tile and the posted NPC rows named `name` (trimmed,
/// case-insensitive), since login.
fn keeper_rows(pages: &dyn Pages, name: &str) -> Option<(Tile, Vec<KeeperRow>)> {
    let here = pages.here()?;
    let mut rows = Vec::new();
    pages.for_each_npc(&mut |npc| {
        if npc.name.trim().eq_ignore_ascii_case(name) {
            rows.extend(KeeperRow::of(npc, here));
        }
        ControlFlow::Continue(())
    });
    Some((here, rows))
}

/// The candidates on the live reach view `view` (when the player stands on
/// it), else by distance.
fn choose(rows: &[KeeperRow], view: &ReachQueryView, here: WorldTile) -> Option<Keeper> {
    let live = flood::live(Some(view), Some(here)).zip(Some(here));
    shop_open::choose_keeper(rows.iter().map(KeeperRow::candidate), live)
}

/// The keeper named `name`: the reachable one with the shortest walk on a
/// live reach view, else the nearest.
pub(super) fn resolve(host: &dyn Host, name: &str) -> Option<Keeper> {
    let name = name.trim();
    let (here, rows) = with_scene(host, |scene| keeper_rows(scene.since_login(), name))?;
    with_reach_view(host, |view| choose(&rows, view, here.world()))
}
