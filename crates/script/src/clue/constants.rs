//! The clue machine's frozen constants: wait windows, page tokens, and the
//! selected aliases and names it matches on.

use super::*;

/// Shared radius for clue destination walks and posted loc approach facts.
pub const ARRIVE_RADIUS: i32 = 1;

/// Frozen `DUEL_CLUE_ID` (`duelTravel.ts:11`): the packed constrained clue
/// whose trail crosses the Duel Arena.
pub const DUEL_CLUE_ID: i32 = 3554;

/// Frozen `DUEL_CLUE_TILE` (`duelTravel.ts:12`): the tile that clue's dig
/// lands on, past the crossing.
pub const DUEL_CLUE_TILE: Tile = Tile {
    x: 3374,
    z: 3250,
    level: 0,
};

/// Native clue recovery identity, available without an isolate.
///
/// Slot-retained clue debt. M-297 installs stripped gear and the abandon latch
/// during the atomic host/Load clue cutover; this has no action tokens.
#[derive(Default)]
pub struct ClueRecovery {
    _private: (),
}

/// No selected pin. The same public token the landed V8 held-step wrapper
/// publishes: the machine refuses with it rather than calling a page empty.
pub(super) const MISSING_SELECTED_DATA: &str = "missing-selected-data";

/// The token is not this machine's live one.
pub(super) const STALE: &str = "stale";

/// The live session was aborted out from under the token by the generation
/// bump (reset / stop). The token is dead and nothing is emitted for it.
pub(super) const ABORTED: &str = "aborted";

/// The exact completion status a finished collect posts. This machine's own
/// seat; adapters forward it and never remap another kind onto it.
pub(super) const CLUE_SOLVED: &str = "clue solved";

/// Continue kind between the solved status and `done`: the sibling grind may
/// take the next tick. No verb rides it and the token stays live.
pub(super) const GRIND_READY: &str = "grind-ready";

/// The finished collect's own end: the token dies with it, so a later run with
/// that token is `stale`. Never a hunt `status: "done"` — it is this machine's
/// own `kind`.
pub(super) const DONE: &str = "done";

/// A fresh death-chat observation from the shared Rust latch kills the token.
/// Compatibility and native authority both precede freeze/hold; posted hitpoints
/// are not death authority.
pub(super) const DEAD: &str = "dead";

/// An arrived dig with no posted Spade: a named wait-class. The token stays
/// live and nothing is fetched.
pub(super) const SUPPLIES_NEEDED: &str = "supplies-needed";

/// The owned wizard left the page outside the grace without a health-0 kill:
/// the encounter is lost and the token dies with it.
pub(super) const GUARDIAN_LOST: &str = "guardian-lost";

/// Frozen `REWARD_WAIT_MS`: window for the reward interface and first loot
/// row after the Open. Freeze pauses it.
pub(super) const COLLECT_WAIT_MS: u64 = 2_000;

/// Frozen `_hard_` casket marker, captured from the alias while the row is
/// still held.
pub(super) const HARD_MARKER: &str = "_hard_";

/// The frozen `collectReward` ground action: the posted op a ground row must
/// list before its Take is dispatched.
pub(super) const TAKE: &str = "Take";

/// The frozen `collectReward` pack-full action: one Dropped food row frees the
/// slot the next Take needs.
pub(super) const DROP: &str = "Drop";

/// Frozen `Guardian.ts` spawn radius: a posted npc farther than this many
/// tiles from `here` is not this Dig's spawn.
pub(super) const GUARDIAN_RADIUS: i32 = 12;

/// Frozen `PuzzleBox.OPEN_WAIT_MS`: time the held box's Open has to post a
/// readable board.
pub(super) const OPEN_WAIT_MS: u64 = 5_000;

/// Frozen `PuzzleBox.MOVE_SETTLE_MS`: time one `puzzle-move` has to land.
pub(super) const MOVE_SETTLE_MS: u64 = 2_000;

/// Frozen `PuzzleBox.CLOSE_WAIT_MS`: time the single close waits for the board
/// to go.
pub(super) const CLOSE_WAIT_MS: u64 = 3_000;

/// Frozen `PuzzleBox.STALL_LIMIT`: refused clicks and unlanded settles before
/// the attempt gives up.
pub(super) const STALL_LIMIT: u32 = 8;

/// The frozen `PuzzleBox.MAX_MOVES`: the landed moves one attempt may spend.
pub(super) const MAX_MOVES: u32 = 600;

/// Frozen `KILL_GRACE_MS`: an owned index may leave the page inside this
/// window and still be this token's kill. Read against the owned wizard's
/// last-seen, which a thaw shifts so a freeze never spends it.
pub(super) const KILL_GRACE_MS: u64 = 6_000;

/// The frozen npc action the wizard is Attacked with, matched on the posted
/// action strings the way the landed loc picker matches its own.
pub(super) const ATTACK: &str = "Attack";

/// The `talk_key.keys` matcher kind carrying a packed npc id; `category` and
/// bare `name` rows stay idle.
pub(super) const KEEPER_TYPE: &str = "type";

/// Posted `target_kind` of `2` marks a player row.
pub(super) const PLAYER_KIND: i32 = 2;

/// Selected `trail_sextant` param: `yes` marks the rows that need the
/// coordinate trio. Read on the identified row alone.
pub(super) const TRAIL_SEXTANT: &str = "trail_sextant";

/// The selected param value that reads as "this row needs the coordinate
/// tools". No other value is one, and a row that posted none is not.
pub(super) const SEXTANT_YES: &str = "yes";

/// The three selected item aliases of the trio, in frozen `nextCoordTool`
/// order.
pub(super) const TRIO_ITEMS: [&str; 3] = ["trail_sextant", "trail_watch", "trail_chart"];

/// The three selected giver aliases of `trio_givers`, in frozen
/// `nextCoordTool` order per tool.
pub(super) const OBSERVATORY_PROFESSOR: &str = "observatory_professor";
pub(super) const MURPHY: &str = "murphy";
pub(super) const BROTHER_KOJO: &str = "brother_kojo";

/// The two closed-handler professor options, ASCII-folded against posted
/// `chat_options`; a list with no such row waits.
pub(super) const PROFESSOR_OPTIONS: [&str; 2] = [
    "Talk about Treasure Trails.",
    "I've lost my navigation chart.",
];

/// Clue-local chat verbs: `continue` carries nothing, and `answer` carries the
/// posted option's 1-based slot.
pub(super) const CONTINUE: &str = "continue";
pub(super) const ANSWER: &str = "answer";

/// Post-dialog / post-countdialog settle window for talk steps.
/// `trail_clue_medium.rs2:190-199` executes `if_close; p_delay(0); p_countdialog;`
/// and `p_delay(0); ~chatnpc($correct_chat);` with a 1-tick (600 ms) modal-free gap
/// on each side; sending `OpNpc` during that gap clears the active `COUNTDIALOG`
/// or reply script (`OpNpcHandler.ts:47`). Three ticks (1,800 ms) bridge the
/// packet turnaround plus `p_delay(0)` without stalling a genuine re-talk.
pub(super) const TALK_SETTLE_MS: u64 = 1_800;

/// Frozen `food.js` option keys fed to `food_policy::food_forms_for`; only the
/// returned forms are compared to posted names.
pub(super) const FOOD_OPTION_KEYS: [&str; 25] = [
    "Shark",
    "Lobster",
    "Swordfish",
    "Tuna",
    "Salmon",
    "Trout",
    "Pike",
    "Bass",
    "Herring",
    "Sardine",
    "Anchovies",
    "Shrimps",
    "Cooked meat",
    "Cooked chicken",
    "Bread",
    "Stew",
    "Cake",
    "Chocolate cake",
    "Plain pizza",
    "Meat pizza",
    "Anchovy pizza",
    "Pineapple pizza",
    "Redberry pie",
    "Meat pie",
    "Apple pie",
];

/// The identified row's role for the held casket item. Membership is the
/// landed identify's; this only reads the role it returned.
pub(super) const CASKET_ROLE: &str = "casket";

/// The frozen casket arm's action. The held step's other half is the selected
/// item display name, so the host resolves the item by name.
pub(super) const OPEN: &str = "Open";

/// The frozen `talk_op` prefix: the landed `reach.rs` / `dialog.rs` rule reads
/// the **first** posted action whose first four characters are `talk`, ignoring
/// ASCII case, and emits that posted string — `Talk-to` when the page lists it,
/// `Talk` otherwise. The dash is not part of the rule.
pub(super) const TALK_PREFIX: &str = "talk";

/// The frozen `_challenge` suffix the selected `challenge_answers` aliases
/// carry beside their parent clue's alias: `path_join` strips it onto the
/// parent talk step, and the scroll id itself is never a step.
pub(super) const CHALLENGE_SUFFIX: &str = "_challenge";

/// The frozen `SPADE_NAME = 'Spade'`: the Dig verb's item identity. The host
/// resolves the first inventory row with this display name, so this is the
/// selected-verified display and never the membership alias, never an item id
/// and never a scan of the item table.
pub(super) const SPADE_NAME: &str = "Spade";

/// The frozen `'dig'` arm's action: the held step's other half beside the
/// Spade display name.
pub(super) const DIG: &str = "Dig";

/// The selected Shantay-pass alias; its own selected id is the only short this
/// arm shops for.
pub(super) const SHANTAY_PASS: &str = "shantay_pass";

/// The toll keeper's packed type, fallback name, action and unique spawn. The
/// frozen `(3304, 3122, 0)` stand is off by one in z and is not ported.
pub(super) const SHANTAY_NPC_ID: i32 = 836;
pub(super) const SHANTAY_NAME: &str = "Shantay";
pub(super) const TRADE: &str = "Trade";
pub(super) const SHANTAY_X: i32 = 3304;
pub(super) const SHANTAY_Z: i32 = 3123;
pub(super) const SHANTAY_LEVEL: i32 = 0;

/// The one shop op: one chunk of the short's stock.
pub(super) const BUY: &str = "buy";

/// The named wait-class for a trip that did not land the short; the token
/// lives.
pub(super) const NO_SHOP: &str = "no-shop";

/// Per-step observation window for one shop step; a frozen session never
/// spends it.
pub(super) const SHOP_WAIT_MS: u64 = 2_000;

/// Frozen `abandon`: the clue is left in the pack. Not triggered in
/// production.
pub(super) const ABANDON: &str = "abandon";

/// Begin refusal for the row left in the pack; a different held row or
/// `retry` clears it.
pub(super) const ABANDONED: &str = "abandoned";

/// The wrapper writes page numbers as JSON integers.
pub(super) fn i32_of(value: &Value) -> Option<i32> {
    i32::try_from(value.as_i64()?).ok()
}

/// One posted integer field of a machine verb or a control payload — the
/// combat verb's stand tile, and the payload's own `self_slot`-shaped fields.
/// A missing, null or non-integer field is `None`: the machine never rounds a
/// posted value into the number it wants.
pub(super) fn posted_i32(row: &Value, key: &str) -> Option<i32> {
    row.get(key).and_then(i32_of)
}
