# Reach rules for contributors

> **Audience:** you change code that decides whether the player can use a loc, an
> NPC or a ground item from where it stands, or where it must walk first. At the
> end you know the one place that decides it.

The `script` crate owns one module for this, `reach_rules`. Every caller asks it
and none keeps its own copy of the rule: the Quester steps and chooser, the
dialogue approach, combat target picks, the Gatherer, banking, thieving, native
walk arrival, and the rs2b0t compat members (`Reach.npcDialog`, `Reach.entityOp`,
`Reach.locOp`). A caller keeps what comes after the verdict: the click, its
settlement, its retries and its waits.

## The two engine triggers

The server runs one of two scripts for a click, and `Serve` names which one.

| Trigger | Runs when | Engine source |
| --- | --- | --- |
| Operate (`[oploc…]`, `[opnpc…]`, `[opobj…]`) | The player stands at the target. | `PathingEntity.ts:407-414`, `ReachStrategy.ts` |
| Approach (`[aploc…]`, `[apnpc…]`, `[apobjt…]`) | The player is within the approach range with line of sight. | `Player.ts:1185-1217`, `PathingEntity.ts:422-436`, `GameMap.ts:467-469` |

The content decides which one an operation has. The generated loc and NPC rows
carry `ap_triggers` (see [Generate the selected game data](selected-data-generation.md)),
and `Serve::of(mode, reachable)` reads them.

## A target is a rectangle

`Target` is the rectangle the engine measures against:

- a loc: its rotated footprint (`Target::loc`),
- an NPC: its `size` x `size` square (`Target::npc`, `Target::npc_at`),
- a ground item: one tile (`Target::ground`).

An NPC is a pathing entity, so the approach trigger never serves a player who
stands under it (`PathingEntity.ts:426-429`). A loc or a ground item can be
approached from its own tile.

## What it answers

| Question | Function |
| --- | --- |
| Can the click go out now? | `Target::ready` |
| Where must the player walk first? | `Target::walk` (a `WalkRequest`, or `None`): for an NPC, the nearest legal stand beside it at radius 0, so the walk ends where the NPC is operable |
| Does the player stand at the target? | `Target::operable` |
| Is the player in range, and does it see the target? | `Target::in_range`, `Target::range_ready` |
| Which reachable tile serves it? | `Target::stand`, `Target::range_stand`, `Target::route_stand` |
| How many steps away is it? | `Target::steps` |
| Is a stand reachable at all? | `Target::reachable` |
| Which untried reachable tile stands beside an NPC? (a caller that tries one stand per attempt) | `Target::next_stand_in` |
| What does a caller that posts the verdict report? (the rs2b0t clue pages) | `Target::footprint_operable`, `Target::stand_facts` |
| Does a walk request count as arrived? | `reach_rules::arrived` |
| Door and gate rules | `wall_operable`, `straight_wall_known`, `wall_stand_reachable`, `loc_walk_request`, `loc_wall_fallback_request`, `door_walk` |

The functions that need no snapshot (`steps_in`, `reachable_in`, `npc_operable_in`,
`next_stand_in`, `wall_operable`, `wall_stand_reachable`, `door_walk`) read the
posted reach flood only. They exist for the compat members, which hold the flood
and the scene rows but not the native snapshot.

## Rules to keep

- **Unknown is not unreachable.** A flood that does not start on the player's
  tile (`flood::live`) says nothing. Where the geometry is unknown, the check is
  the straight line: within one tile of the rectangle.
- **A wall the engine models is decided by the wall rule.** For a straight wall
  (`straight_wall_known`), `wall_operable` is the whole answer: a tile beside the
  wall on the refused side is not an operating tile, and the walk goes to a tile
  the rule accepts. Only a wall shape the step masks do not model keeps the plain
  tile arrival. The verdict holds with or without a posted scene.
- **A walk ends where its click is served.** A walk that `Target::walk` asks for
  arrives on a tile the same target's `Target::ready` accepts. With a live flood,
  an NPC's walk goes to a tile beside it, not to its own tile at radius one,
  which a player under it or on its diagonal has already reached. Without one
  (or with no stand in it) the router walks to the NPC, and the flood posted on
  arrival names the stand.
- **No allocation.** The decisions callers repeat every tick allocate nothing.
  `reach_rules/tests.rs` counts it.
- **Change the rule here.** A fix for a stand, range or door case goes in this
  module with a test in both directions, not in one caller.
