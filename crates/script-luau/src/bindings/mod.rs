//! The Luau API: one static table and one thin function for each member
//! (ADR 0023 items 3, 19 and 20; `LUAU-DESIGN-1114/design-r3.md` 7.1, 7.4).
//!
//! A binding converts its arguments, makes at most one call on its `host`,
//! and converts the result. It holds no logic of its own. A read binding
//! reads the lent frame and makes no call. `tests/thinness.rs` parses this
//! directory and keeps it so.

pub(crate) mod convert;
mod host;
mod reads;
mod session;
mod team;
mod world;

pub(crate) use host::{Frame, Host};
pub(crate) use reads::*;
pub(crate) use session::*;
pub(crate) use team::*;
pub(crate) use world::*;

use convert::{Args, Reply};
use mlua::{Lua, MultiValue};

/// The member classes of `design-r3.md` 7.1 item 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Reads the lent frame. No call on the host.
    Read,
    /// One host call that returns at once.
    Request,
    /// One host call that starts a wait. The prelude yields after it.
    Await,
    /// Writes run output. It takes every argument.
    Output,
}

/// How the registration function reaches a binding.
#[derive(Clone, Copy)]
pub(crate) enum Call {
    Frame(fn(&Lua, &Frame<'_>, &Args) -> Reply),
    Host(fn(&Lua, Host<'_>, &Args) -> Reply),
    Output(fn(&Lua, Host<'_>, &MultiValue) -> Reply),
}

/// One row of [`BINDINGS`].
pub(crate) struct Binding {
    /// The path under `api`, with `.` between a group and a member.
    pub(crate) path: &'static str,
    pub(crate) kind: Kind,
    /// The largest argument count. An `Output` row takes any count.
    pub(crate) arity: usize,
    pub(crate) call: Call,
    /// The Luau type of the member.
    pub(crate) signature: &'static str,
    pub(crate) doc: &'static str,
}

/// One public projection of a row, for the census and the type generator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApiMember {
    pub path: &'static str,
    pub kind: Kind,
    pub signature: &'static str,
    pub doc: &'static str,
}

/// Every member that a VM exposes under `api`, in table order.
pub fn api_members() -> impl Iterator<Item = ApiMember> {
    BINDINGS.iter().map(|row| ApiMember {
        path: row.path,
        kind: row.kind,
        signature: row.signature,
        doc: row.doc,
    })
}

pub(crate) static BINDINGS: &[Binding] = &[
    Binding {
        path: "log",
        kind: Kind::Output,
        arity: usize::MAX,
        call: Call::Output(log),
        signature: "(...any) -> ()",
        doc: "Write one log line: the values joined by tabs.",
    },
    Binding {
        path: "stop",
        kind: Kind::Request,
        arity: 1,
        call: Call::Host(stop),
        signature: "(reason: string?) -> never",
        doc: "Stop the script. The entry ends at the call; onStop runs once.",
    },
    Binding {
        path: "wait",
        kind: Kind::Await,
        arity: 0,
        call: Call::Host(wait),
        signature: "() -> ()",
        doc: "Suspend tick until the next unheld game tick.",
    },
    Binding {
        path: "settings.str",
        kind: Kind::Request,
        arity: 2,
        call: Call::Host(settings_str),
        signature: "(key: string, fallback: string?) -> string",
        doc: "The text setting `key`, or `fallback` (\"\" when absent).",
    },
    Binding {
        path: "settings.num",
        kind: Kind::Request,
        arity: 2,
        call: Call::Host(settings_num),
        signature: "(key: string, fallback: number?) -> number",
        doc: "The number setting `key`, or `fallback` (0 when absent).",
    },
    Binding {
        path: "settings.bool",
        kind: Kind::Request,
        arity: 2,
        call: Call::Host(settings_bool),
        signature: "(key: string, fallback: boolean?) -> boolean",
        doc: "The boolean setting `key`, or `fallback` (false when absent).",
    },
    Binding {
        path: "status.tick",
        kind: Kind::Read,
        arity: 0,
        call: Call::Frame(status_tick),
        signature: "() -> number",
        doc: "The game tick of the lent input.",
    },
    Binding {
        path: "status.inGame",
        kind: Kind::Read,
        arity: 0,
        call: Call::Frame(status_in_game),
        signature: "() -> boolean",
        doc: "Whether the client is in game.",
    },
    Binding {
        path: "status.tile",
        kind: Kind::Read,
        arity: 0,
        call: Call::Frame(status_tile),
        signature: "() -> (number?, number?, number?)",
        doc: "The player's x, z and level, or nil when the host has no tile.",
    },
    Binding {
        path: "status.runEnergy",
        kind: Kind::Read,
        arity: 0,
        call: Call::Frame(status_run_energy),
        signature: "() -> number",
        doc: "The run energy.",
    },
    Binding {
        path: "status.runEnabled",
        kind: Kind::Read,
        arity: 0,
        call: Call::Frame(status_run_enabled),
        signature: "() -> boolean",
        doc: "Whether run is on.",
    },
    Binding {
        path: "status.inCombat",
        kind: Kind::Read,
        arity: 0,
        call: Call::Frame(status_in_combat),
        signature: "() -> boolean",
        doc: "Whether the player is in combat.",
    },
    Binding {
        path: "status.animating",
        kind: Kind::Read,
        arity: 0,
        call: Call::Frame(status_animating),
        signature: "() -> boolean",
        doc: "Whether the player animates.",
    },
    Binding {
        path: "status.name",
        kind: Kind::Read,
        arity: 0,
        call: Call::Frame(status_name),
        signature: "() -> string?",
        doc: "The player's name, or nil.",
    },
    Binding {
        path: "walk.to",
        kind: Kind::Await,
        arity: 4,
        call: Call::Host(walk_to),
        signature: "(x: number, z: number, level: number, options: WalkOptions?) -> WalkResult",
        doc: "Walk to the exact tile and wait for the walk outcome.",
    },
    Binding {
        path: "walk.near",
        kind: Kind::Await,
        arity: 5,
        call: Call::Host(walk_near),
        signature:
            "(x: number, z: number, level: number, radius: number, options: WalkOptions?) -> WalkResult",
        doc: "Walk to within `radius` tiles and wait for the walk outcome.",
    },
    Binding {
        path: "walk.nearestBank",
        kind: Kind::Request,
        arity: 0,
        call: Call::Host(walk_nearest_bank),
        signature: "() -> ()",
        doc: "Queue a walk to the nearest packed bank stand.",
    },
    Binding {
        path: "bank.openNearest",
        kind: Kind::Await,
        arity: 0,
        call: Call::Host(bank_open_nearest),
        signature: "() -> BankResult",
        doc: "Open the nearest world bank; return its typed seat status and value.",
    },
    Binding {
        path: "bank.depositAll",
        kind: Kind::Await,
        arity: 0,
        call: Call::Host(bank_deposit_all),
        signature: "() -> BankResult",
        doc: "Deposit all bankable backpack items; return the typed seat status and value.",
    },
    Binding {
        path: "bank.close",
        kind: Kind::Await,
        arity: 0,
        call: Call::Host(bank_close),
        signature: "() -> BankResult",
        doc: "Close the current bank; return the typed seat status and value.",
    },
    Binding {
        path: "bank.openBooth",
        kind: Kind::Request,
        arity: 5,
        call: Call::Host(bank_open_booth),
        signature: "(x: number, z: number, level: number, id: number, options: OpenBoothOptions?) -> ()",
        doc: "Queue opening the exact bank booth loc at `(x, z, level)` with `id`.",
    },
    Binding {
        path: "bank.openStand",
        kind: Kind::Request,
        arity: 5,
        call: Call::Host(bank_open_stand),
        signature: "(x: number, z: number, level: number, kind: string, options: OpenStandOptions?) -> ()",
        doc: "Queue opening a packed bank stand (`booth` or `npc`) at `(x, z, level)`.",
    },
    Binding {
        path: "bank.closeNow",
        kind: Kind::Request,
        arity: 0,
        call: Call::Host(bank_close_now),
        signature: "() -> ()",
        doc: "Queue closing the open bank interface immediately.",
    },
    Binding {
        path: "bank.setNoteMode",
        kind: Kind::Request,
        arity: 1,
        call: Call::Host(bank_set_note_mode),
        signature: "(on: boolean) -> ()",
        doc: "Queue toggling bank withdraw-as-note mode.",
    },
    Binding {
        path: "bank.deposit",
        kind: Kind::Request,
        arity: 1,
        call: Call::Host(bank_deposit),
        signature: "(name: string) -> ()",
        doc: "Queue depositing all copies of the named item into the open bank.",
    },
    Binding {
        path: "bank.withdraw",
        kind: Kind::Request,
        arity: 2,
        call: Call::Host(bank_withdraw),
        signature: "(name: string, action: string) -> ()",
        doc: "Queue withdrawing the named item from the open bank with `action`.",
    },
    Binding {
        path: "bank.withdrawX",
        kind: Kind::Request,
        arity: 1,
        call: Call::Host(bank_withdraw_x),
        signature: "(request: WithdrawXRequest) -> ()",
        doc: "Queue a host-owned counted bank withdrawal for the current bank generation.",
    },
    Binding {
        path: "bank.generation",
        kind: Kind::Read,
        arity: 0,
        call: Call::Frame(bank_generation),
        signature: "() -> number",
        doc: "The current bank session generation from the lent snapshot.",
    },
    Binding {
        path: "dialog.continue",
        kind: Kind::Request,
        arity: 0,
        call: Call::Host(dialog_continue),
        signature: "() -> ()",
        doc: "Queue the current dialog's Continue option.",
    },
    Binding {
        path: "dialog.answer",
        kind: Kind::Request,
        arity: 1,
        call: Call::Host(dialog_answer),
        signature: "(option: number) -> ()",
        doc: "Queue a 1-based dialog option.",
    },
    Binding {
        path: "equipment.remove",
        kind: Kind::Request,
        arity: 1,
        call: Call::Host(equipment_remove),
        signature: "(name: string) -> ()",
        doc: "Queue removing the named worn item.",
    },
    Binding {
        path: "equipment.wear",
        kind: Kind::Request,
        arity: 1,
        call: Call::Host(equipment_wear),
        signature: "(name: string) -> ()",
        doc: "Queue wearing the named carried item.",
    },
    Binding {
        path: "interface.button",
        kind: Kind::Request,
        arity: 1,
        call: Call::Host(interface_button),
        signature: "(component_id: number) -> ()",
        doc: "Queue clicking the identified interface component.",
    },
    Binding {
        path: "inventory.option",
        kind: Kind::Request,
        arity: 2,
        call: Call::Host(inventory_option),
        signature: "(name: string, option: number) -> ()",
        doc: "Queue the named carried item's 1-based option.",
    },
    Binding {
        path: "inventory.useOn",
        kind: Kind::Request,
        arity: 2,
        call: Call::Host(inventory_use_on),
        signature: "(source: string, target: string) -> ()",
        doc: "Queue using one carried item on another by name.",
    },
    Binding {
        path: "loc.interact",
        kind: Kind::Request,
        arity: 2,
        call: Call::Host(loc_interact),
        signature: "(tile: Tile, action: string) -> ()",
        doc: "Queue the loc option at the exact tile, without an id fallback.",
    },

    Binding {
        path: "interact.npc",
        kind: Kind::Request,
        arity: 3,
        call: Call::Host(interact_npc),
        signature: "(name: string, action: string, index: number?) -> ()",
        doc: "Queue one NPC action by name, optionally at an exact index.",
    },
    Binding {
        path: "interact.loc",
        kind: Kind::Request,
        arity: 5,
        call: Call::Host(interact_loc),
        signature: "(x: number, z: number, level: number, action: string, id: number) -> ()",
        doc: "Queue one loc action at the exact tile and loc id.",
    },
    Binding {
        path: "interact.obj",
        kind: Kind::Request,
        arity: 5,
        call: Call::Host(interact_obj),
        signature: "(x: number, z: number, level: number, action: string, id: number) -> ()",
        doc: "Queue one ground-item action at the exact tile and item id.",
    },
    Binding {
        path: "interact.player",
        kind: Kind::Request,
        arity: 2,
        call: Call::Host(interact_player),
        signature: "(name: string, action: string) -> ()",
        doc: "Queue one player action by name.",
    },
    Binding {
        path: "interact.held",
        kind: Kind::Request,
        arity: 4,
        call: Call::Host(interact_held),
        signature:
            "(name: string, action: string, slot: number, target_item_id: number) -> ()",
        doc: "Queue one held-item action by exact item slot and target id.",
    },
    Binding {
        path: "interact.heldByName",
        kind: Kind::Request,
        arity: 2,
        call: Call::Host(interact_held_by_name),
        signature: "(name: string, action: string) -> ()",
        doc: "Queue one held-item action by item name and action label.",
    },
    Binding {
        path: "route.inspect",
        kind: Kind::Request,
        arity: 3,
        call: Call::Host(route_inspect),
        signature: "(from: Tile, to: Tile, options: InspectRouteOptions?) -> ()",
        doc: "Queue one route-inspection query between `from` and `to`.",
    },
    Binding {
        path: "route.result",
        kind: Kind::Read,
        arity: 0,
        call: Call::Frame(route_result),
        signature: "() -> RouteInspectResult?",
        doc: "Read the latest route-inspection result from the lent snapshot, or nil.",
    },
    Binding {
        path: "puzzle.move",
        kind: Kind::Request,
        arity: 4,
        call: Call::Host(puzzle_move),
        signature: "(id: number, slot: number, component: number, generation: number) -> ()",
        doc: "Queue sliding one piece on the open puzzle board under `generation`.",
    },
    Binding {
        path: "puzzle.board",
        kind: Kind::Read,
        arity: 0,
        call: Call::Frame(puzzle_board),
        signature: "() -> PuzzleBoard?",
        doc: "Read the open puzzle board from the lent snapshot, or nil.",
    },
    Binding {
        path: "combat.fight",
        kind: Kind::Await,
        arity: 1,
        call: Call::Host(combat_fight),
        signature: "(request: CombatRequest) -> CombatOutcome",
        doc: "Run one native combat fight and return its typed outcome.",
    },
    #[cfg(feature = "neural-combat")]
    Binding {
        path: "combat.neural",
        kind: Kind::Await,
        arity: 1,
        call: Call::Host(combat_neural),
        signature: "(request: NeuralCombatRequest) -> NeuralCombatOutcome",
        doc: "Run one host-owned neural combat session (feature `neural-combat`) and return its typed outcome.",
    },
    Binding {
        path: "gather.run",
        kind: Kind::Await,
        arity: 1,
        call: Call::Host(gather_run),
        signature: "(settings: GatherSettings?) -> GatherOutcome",
        doc: "Run one native Gatherer session and return its typed outcome.",
    },
    Binding {
        path: "questStatus",
        kind: Kind::Read,
        arity: 1,
        call: Call::Frame(quest_status),
        signature: "(name: string) -> QuestStatusResult",
        doc: "Read one quest-tab row status from the lent snapshot.",
    },
    Binding {
        path: "questPaths",
        kind: Kind::Read,
        arity: 0,
        call: Call::Frame(quest_paths),
        signature: "() -> { QuestPathRow }",
        doc: "Read the index of released quest Paths.",
    },
    Binding {
        path: "questProgress",
        kind: Kind::Await,
        arity: 1,
        call: Call::Host(quest_progress),
        signature: "(quest: string) -> QuestProgressOutcome",
        doc: "Run one owned quest progress read and return its typed progress page.",
    },
    Binding {
        path: "stat",
        kind: Kind::Read,
        arity: 1,
        call: Call::Frame(stat_read),
        signature: "(skill: string) -> StatRow?",
        doc: "The skill's level, base level and xp, or nil for an unknown skill.",
    },
    Binding {
        path: "inventory.items",
        kind: Kind::Read,
        arity: 0,
        call: Call::Frame(inventory_items),
        signature: "() -> { ItemRow }",
        doc: "The occupied backpack slots from the lent snapshot.",
    },
    Binding {
        path: "inventory.count",
        kind: Kind::Read,
        arity: 1,
        call: Call::Frame(inventory_count),
        signature: "(nameOrId: string | number) -> number",
        doc: "Total units of one carried item, by name or id.",
    },
    Binding {
        path: "inventory.free",
        kind: Kind::Read,
        arity: 0,
        call: Call::Frame(inventory_free),
        signature: "() -> number",
        doc: "The free backpack slots.",
    },
    Binding {
        path: "inventory.useOnLoc",
        kind: Kind::Request,
        arity: 3,
        call: Call::Host(inventory_use_on_loc),
        signature: "(itemNameOrId: string | number, locNameOrId: string | number, tile: Tile?) -> ()",
        doc: "Queue using a carried item on a scene loc, named at `tile` or the nearest match.",
    },
    Binding {
        path: "equipment.items",
        kind: Kind::Read,
        arity: 0,
        call: Call::Frame(equipment_items),
        signature: "() -> { ItemRow }",
        doc: "The occupied worn slots from the lent snapshot.",
    },
    Binding {
        path: "equipment.count",
        kind: Kind::Read,
        arity: 1,
        call: Call::Frame(equipment_count),
        signature: "(nameOrId: string | number) -> number",
        doc: "Total units of one worn item, by name or id.",
    },
    Binding {
        path: "bank.count",
        kind: Kind::Read,
        arity: 1,
        call: Call::Frame(bank_count),
        signature: "(nameOrId: string | number) -> number?",
        doc: "Total units of one item in the open bank, or nil while no bank is observable.",
    },
    Binding {
        path: "npcs",
        kind: Kind::Read,
        arity: 1,
        call: Call::Frame(npcs_read),
        signature: "(filter: EntityFilter?) -> { NpcRow }",
        doc: "The nearest matching NPCs, at most 64, nearest first.",
    },
    Binding {
        path: "locs",
        kind: Kind::Read,
        arity: 1,
        call: Call::Frame(locs_read),
        signature: "(filter: EntityFilter?) -> { LocRow }",
        doc: "The nearest matching locs, at most 64, nearest first.",
    },
    Binding {
        path: "ground",
        kind: Kind::Read,
        arity: 1,
        call: Call::Frame(ground_read),
        signature: "(filter: EntityFilter?) -> { GroundRow }",
        doc: "The nearest matching ground stacks, at most 64, nearest first.",
    },
    Binding {
        path: "walkable",
        kind: Kind::Read,
        arity: 3,
        call: Call::Frame(walkable_read),
        signature: "(x: number, z: number, level: number?) -> boolean",
        doc: "Whether the loaded scene marks the tile walkable.",
    },
    Binding {
        path: "team.join",
        kind: Kind::Request,
        arity: 1,
        call: Call::Host(team_join),
        signature: "(roster: { string }) -> TeamSeat?",
        doc: "Queue joining the team of this roster; the role and size, or nil while the player's name is unknown.",
    },
    Binding {
        path: "team.leave",
        kind: Kind::Request,
        arity: 0,
        call: Call::Host(team_leave),
        signature: "() -> ()",
        doc: "Queue leaving the team.",
    },
    Binding {
        path: "team.lead",
        kind: Kind::Request,
        arity: 0,
        call: Call::Host(team_lead),
        signature: "() -> ()",
        doc: "Queue handing the lead to the next active member.",
    },
    Binding {
        path: "team.state",
        kind: Kind::Read,
        arity: 0,
        call: Call::Frame(team_state),
        signature: "() -> TeamState?",
        doc: "The team as the hub reads now, or nil when not on a team.",
    },
    Binding {
        path: "team.signal",
        kind: Kind::Request,
        arity: 3,
        call: Call::Host(team_signal),
        signature: "(kind: string, value: any, options: SignalOptions?) -> ()",
        doc: "Queue publishing a bounded signal; a nil value clears it.",
    },
    Binding {
        path: "team.get",
        kind: Kind::Read,
        arity: 2,
        call: Call::Frame(team_get),
        signature: "(kind: string, roleOrAll: (number | \"team\")?) -> any",
        doc: "The live signal of one member (default: this one) or of the team.",
    },
    Binding {
        path: "shop.buy",
        kind: Kind::Await,
        arity: 1,
        call: Call::Host(shop_buy),
        signature: "(request: ShopBuyRequest) -> ShopBuyResult",
        doc: "Buy from a named keeper and wait for the purchase receipt.",
    },
    Binding {
        path: "acquire",
        kind: Kind::Await,
        arity: 3,
        call: Call::Host(acquire_item),
        signature: "(item: string, quantity: number?, opts: AcquireOptions?) -> AcquireResult",
        doc: "Acquire an item via bank, ground spawn, shop, gather, or craft and return the receipt.",
    },
    Binding {
        path: "can_acquire",
        kind: Kind::Await,
        arity: 3,
        call: Call::Host(can_acquire_item),
        signature: "(item: string, quantity: number?, opts: AcquireOptions?) -> AcquireResult",
        doc: "Dry-run the recipe DAG for an item without moving and return the plan or refusal.",
    },
];
