# Luau API v2 reference

See [writing-luau-scripts.md](writing-luau-scripts.md) for the manifest and
runnable examples.

This page lists every member of the `api` table in the Luau runtime and every
table that a member takes or returns. The
[declaration file](luau-api-v2.d.luau) holds the same surface as Luau types. A
test in `script-luau` compares the declaration file and the member tables on
this page with the runtime, so a member that is not here does not exist.

## Call classes

Each member belongs to one class. The class tells you when you may call it and
whether it waits.

| Class | Behavior |
| --- | --- |
| Read | Reads the game state that the host lends to `tick` and `onPaint`. It never waits. Outside those two entries it raises `game input is lent only to tick and onPaint`. |
| Request | Makes one host call and returns at once. The host sends the queued action before the next game tick. It works only inside `tick`. |
| Await | Makes one host call and suspends `tick` until the host settles it. It works only inside `tick`. |
| Output | Writes script output. It works in every entry. |

`api.settings` members belong to the Request class but work in every entry,
because they read the settings of the run and no game state.

A member refuses more arguments than its signature has, and raises a Luau error
that starts with the member name. A text argument may hold at most 64 KiB.
Every number argument must be a number, never a string. Where the table says
"integer", a number with a fraction is refused.

## Output and control

| Member | Class | What it does |
| --- | --- | --- |
| `api.log(...)` | Output | Writes one log line: the values joined by tabs. A `nil` prints as `nil` and a table as `<table>`. The line may hold 4,096 bytes and 256 values. One entry may write 256 lines and 65,536 bytes; more raises an error at the call. |
| `api.stop(reason?)` | Request | Stops the script. The entry ends at the call and `onStop` runs once. The reason is text, and the default is `"stopped"`. A reason of more than 256 bytes is cut at a character boundary. It works in `tick` and `onPaint`. |
| `api.wait()` | Await | Suspends `tick` until the next game tick that is not held. It returns nothing. |

## Settings

| Member | Class | What it does |
| --- | --- | --- |
| `api.settings.str(key, fallback?)` | Request | The text setting `key`, or `fallback`, or `""`. |
| `api.settings.num(key, fallback?)` | Request | The number setting `key`, or `fallback`, or `0`. |
| `api.settings.bool(key, fallback?)` | Request | The boolean setting `key`, or `fallback`, or `false`. |

Each reader returns the fallback when the saved value has another type. The
settings come from the manifest and the values that the operator saved.

## Status

All status members are Read members with no argument.

| Member | Returns |
| --- | --- |
| `api.status.tick()` | The game tick of the lent state. |
| `api.status.inGame()` | `true` when the client is in the game. |
| `api.status.tile()` | The player's `x`, `z` and `level` as three numbers, or nothing when the host has no tile. |
| `api.status.runEnergy()` | The run energy. |
| `api.status.runEnabled()` | `true` when run is on. |
| `api.status.inCombat()` | `true` when the player is in combat. |
| `api.status.animating()` | `true` when the player animates. |
| `api.status.name()` | The player's name, or `nil`. |

## Walking

| Member | Class | What it does |
| --- | --- | --- |
| `api.walk.to(x, z, level, options?)` | Await | Walks to the exact tile and returns a walk result. |
| `api.walk.near(x, z, level, radius, options?)` | Await | Walks to within `radius` tiles and returns a walk result. |
| `api.walk.nearestBank()` | Request | Queues a walk to the nearest bank stand. |

`options` is a table with the optional booleans `allow_teleports`,
`allow_wilderness`, `allow_bank_fetch` and `allowDangerZones`. Each is `false`
when you omit it. `allowDangerZones` lets the walk cross a zone that the walk
guard refuses; the path-risk bound of the guard still applies.

A walk result has these fields:

| Field | Meaning |
| --- | --- |
| `ok`, `failed` | `ok` is `not failed`. |
| `x`, `z`, `level`, `radius` | The tile and radius that the walk settled on. |
| `blocked`, `no_path` | The host found the end tile blocked, or found no route. |
| `allow_teleports` | Whether teleports were allowed. |
| `cancel_reason` | `"none"` or `"user-input"`. Moving the character by hand cancels a walk. |
| `request_id`, `generation`, `seq` | The host's numbers for the request. |
| `aborted` | Only on a walk that a session reset ended: `"reset"`, `"superseded"`, `"terminated"`, `"user-input"` or `"parent-aborted"`. The position fields are then missing. |

## Banking

| Member | Class | What it does |
| --- | --- | --- |
| `api.bank.openNearest()` | Await | Opens the nearest bank and returns a bank result. |
| `api.bank.depositAll()` | Await | Deposits every bankable backpack item and returns a bank result. |
| `api.bank.close()` | Await | Closes the bank and returns a bank result. |
| `api.bank.openBooth(x, z, level, id, options?)` | Request | Queues opening the bank booth with loc id `id` at the tile. `options` may hold `name` and `action`. |
| `api.bank.openStand(x, z, level, kind, options?)` | Request | Queues opening a bank stand. `kind` is `"booth"` or `"npc"`. `options` may hold `name`, `stand_op` and `choose`. |
| `api.bank.closeNow()` | Request | Queues closing the bank interface at once. |
| `api.bank.setNoteMode(on)` | Request | Queues the withdraw-as-note switch. `on` is a boolean. |
| `api.bank.deposit(name)` | Request | Queues depositing every copy of the named item. |
| `api.bank.withdraw(name, action)` | Request | Queues withdrawing the named item with the bank's own option text, for example `"Withdraw-All"`. |
| `api.bank.withdrawX(request)` | Request | Queues a counted withdrawal. The table needs `name`, `count`, `bank_item_id`, `lands_as_id`, `action` and `bank_generation`. |
| `api.bank.generation()` | Read | The current bank session generation, for `withdrawX`. |
| `api.bank.count(nameOrId)` | Read | The units of one item in the open bank, or `nil` while no bank is observable. |

A bank result has `status`, which is `"done"`, `"failed"`, `"refused"` or
`"aborted"`, and `has_value`. It has `value` when `has_value` is true and
`reason` when the status is `"refused"` or `"aborted"`.

## Interaction

| Member | Class | What it does |
| --- | --- | --- |
| `api.interact.npc(name, action, index?)` | Request | Queues an action on an NPC by name, at an exact index when you give one. |
| `api.interact.loc(x, z, level, action, id)` | Request | Queues an action on the loc with `id` at the exact tile. |
| `api.interact.obj(x, z, level, action, id)` | Request | Queues an action on the ground item with `id` at the exact tile. |
| `api.interact.player(name, action)` | Request | Queues an action on a player by name. |
| `api.interact.held(name, action, slot, target_item_id)` | Request | Queues a held-item action by exact slot and target id. |
| `api.interact.heldByName(name, action)` | Request | Queues a held-item action by item name and action text. |
| `api.loc.interact(tile, action)` | Request | Queues the loc option at the exact tile, with no id fallback. `tile` is `{ x, z, level }`. |
| `api.inventory.option(name, option)` | Request | Queues option 1 to 5 of the named carried item. |
| `api.inventory.useOn(source, target)` | Request | Queues using one carried item on another. |
| `api.equipment.wear(name)` | Request | Queues wearing the named carried item. |
| `api.equipment.remove(name)` | Request | Queues removing the named worn item. |
| `api.inventory.useOnLoc(itemNameOrId, locNameOrId, tile?)` | Request | Queues using a carried item on a scene loc. Give `tile` (`{ x, z, level? }`, level defaults to the player's) to name the loc's tile, or omit it to use the nearest loc that matches. |
| `api.dialog.continue()` | Request | Queues the Continue option of the open dialog. |
| `api.dialog.answer(option)` | Request | Queues a dialog option. The first option is `1`. |
| `api.interface.button(component_id)` | Request | Queues a click on an interface component. |

`api.inventory.*` and `api.equipment.*` resolve the item name against the
backpack or worn items that the host lends. A name that matches no item, or
two different items, is refused.

## World reads

All world reads are Read members. They read the lent snapshot, change
nothing, and refuse a string where a number belongs.

| Member | Class | What it returns |
| --- | --- | --- |
| `api.stat(skill)` | Read | `{ level, base, xp }` for the skill (`"hitpoints"`, `"prayer"`, `"attack"` and so on), or `nil` for an unknown skill. |
| `api.inventory.items()` | Read | The occupied backpack slots as `{ id, name, count, slot }` rows. |
| `api.inventory.count(nameOrId)` | Read | The units of one carried item. A name does not count noted copies; an id counts exactly that item. |
| `api.inventory.free()` | Read | The free backpack slots. |
| `api.equipment.items()` | Read | The occupied worn slots as `{ id, name, count, slot }` rows. |
| `api.equipment.count(nameOrId)` | Read | The units of one worn item. |
| `api.npcs(filter?)` | Read | The nearest matching NPCs as `{ index, id, name, tile, hp, maxHp, inCombat }` rows. `tile` is the south-west tile of the NPC's server position. |
| `api.locs(filter?)` | Read | The nearest matching locs as `{ id, name, tile }` rows. |
| `api.ground(filter?)` | Read | The nearest matching ground stacks as `{ id, name, count, tile }` rows. |
| `api.walkable(x, z, level?)` | Read | `true` when the loaded scene marks the tile walkable. `level` defaults to the player's level. |

`filter` is a table with the optional keys `name` (compared without case),
`id` and `radius` (the largest distance from the player, in tiles). A read
returns at most 64 rows, nearest first, and none while the host has no player
tile.

## Teams

A team is a set of accounts that run on one host and are named by the same
roster. Roles are the 1-based positions in the sorted, lowercase roster.

| Member | Class | What it does |
| --- | --- | --- |
| `api.team.join(roster)` | Request | Queues joining the team. `roster` is a list of 1 to 8 account names that includes this player. Returns `{ role, size }`, or `nil` while the player's name is unknown. |
| `api.team.leave()` | Request | Queues leaving the team. |
| `api.team.lead()` | Request | Queues handing the lead to the next active member. |
| `api.team.state()` | Read | `{ role, size, leader, isLeader, members }`, or `nil` when not on a team. Each member is `{ name, role, state }` with `state` `"active"`, `"suspended"` or `"absent"`. |
| `api.team.signal(kind, value, options?)` | Request | Queues publishing a signal. `value` is `nil` (clears it), a boolean, a number, a string of at most 64 bytes, or a flat record of at most 8 such fields. `options` may hold `scope` (`"member"`, the default, or `"team"`) and `latch` (a boolean; team signals only). |
| `api.team.get(kind, roleOrAll?)` | Read | The signal of one member by role (this member's own when omitted) or of the team with `"team"`; `nil` when none is live. |

A team write is applied on the next host frame, so `api.team.state()` and
`api.team.get` show it one tick later.

## Shops

| Member | Class | What it does |
| --- | --- | --- |
| `api.shop.buy(request)` | Await | Buys from a named keeper and returns `{ bought, held, refusal }`. `request` needs `keeper`, `item` and `quantity` (1 or more). `quantity` is a delta: it buys that many more units on top of what the player already holds. The player must already be near the shop. `refusal` is `nil` on a full purchase, else `"coins"`, `"stock"`, `"space"`, or the text of the refusal. |

## Routes and puzzles

| Member | Class | What it does |
| --- | --- | --- |
| `api.route.inspect(from, to, options?)` | Request | Queues one route query. A tile is `{ x, z, level }`, and a missing `level` is `0` here (`api.inventory.useOnLoc` defaults a missing `level` to the player's level instead). |
| `api.route.result()` | Read | The latest route result, or `nil`. |
| `api.puzzle.move(id, slot, component, generation)` | Request | Queues sliding one piece of the open puzzle board. |
| `api.puzzle.board()` | Read | The open puzzle board, or `nil`. |

`options` of `api.route.inspect` may hold `allow_teleports`,
`allow_wilderness`, `allow_bank_fetch`, `max_expansions` and `avoid`. `avoid`
is a list of at most 16 rectangles `{ minX, maxX, minZ, maxZ, level? }`.

A route result has `seq`, `generation`, `request_id`, `ok`, `reason`,
`bank_planned`, `ticks` and `hops`. Each hop has `kind`, `locId`, `locName`,
`action`, `option`, `ticks`, `from` and `to`.

A puzzle board has `component_id`, `size`, `generation` and `items`. Each item
has `id`, `slot`, `count` and `component_id`.

## Sessions

The session members run a native card to its end and return an outcome table.

| Member | Class | What it does |
| --- | --- | --- |
| `api.combat.fight(request)` | Await | Runs one combat session and returns a combat outcome. |
| `api.combat.neural(request)` | Await | Runs one neural combat session and returns a neural outcome. Only a build with the `neural-combat` feature has it. |
| `api.gather.run(settings?)` | Await | Runs one Gatherer session and returns a gather outcome. |
| `api.questProgress(quest)` | Await | Reads the progress of one quest and returns a quest progress outcome. |
| `api.questStatus(name)` | Read | Reads one row of the quest tab. |
| `api.questPaths()` | Read | Lists the released quest paths. |
| `api.acquire(item, quantity?, opts?)` | Await | Acquires `quantity` (default 1) of `item` via bank, ground spawn, shop, gather, or craft and returns an acquire result. |
| `api.can_acquire(item, quantity?, opts?)` | Await | Dry-runs the recipe DAG for `item` without moving and returns the planned steps or refusal reason. |

Every outcome has a `kind`:

| Kind | Fields |
| --- | --- |
| `"done"` | `value`, a table whose `["end"]` field says how the session ended. |
| `"refused"` | `reason`. The host refused the request, for example with `busy`. |
| `"aborted"` | `reason`: `"reset"`, `"superseded"`, `"terminated"`, `"user-input"` or `"parent-aborted"`. |

Use `value["end"]` with brackets, because `end` is a Luau keyword.

**Combat.** The request table has a required `target` with exactly one of
`npc` (a name or a list of names), `npcId` (an id or a list of ids),
`attackers` (`"npcs"`, `"players"` or `"any"`) and `player` (a name). The other
keys are optional: `pick`, `notTargetingOthers`, `area`, `radius`,
`lostRadius`, `style`, `meleeMode`, `rangedMode`, `spells`, `fallbackSpells`,
`prayer`, `food`, `potions`, `retaliate`, `budgetTicks` and `pvp`. `area` is a
box `{ min_x, min_z, max_x, max_z, level }` or a list of boxes. The value ends
as `"fought"` (with `report`), `"stopped"`, `"interrupted"` (with `cause`: `"pause"`, `"died"`, `"reconnect"` or `"user-input"`),
`"refused"` or `"failed"` (with `reason`).

**Neural combat.** A build with the `neural-combat` feature has `api.combat.neural`.
It hands the fight to the host's neural policy and waits for it to end. Its
result is not a session outcome with a `kind`: it is a table
`{ outcome, ticks, reason?, error? }`. The request table has a required `policy`:
`"pve"` (the bundled PvE model), `"pvp"` (the bundled PvP model) or the
path of an `RLG2` or `RLG1` checkpoint. It has the optional keys `stochastic`
(a boolean, `true` when absent), `temperature` (a finite number above 0, `1.0`
when absent), `stopOnNpcDead` (an npc type id, 0 or more), `maxTicks`
(an integer above 0), `fleeHpPct` (an integer from 1 to 100: flee when out of
food and at or below this HP percentage), `fleeOutOfPrayer` (a boolean: flee
when Prayer potion doses are empty and Prayer is 5 or below; counts the 9
neural action-mask potion kinds, so Super Restore is not counted as a prayer
potion) and `emergencyHp` (an integer from 1 to 255: flee when out of food and
Hitpoints is at or below this value). An unknown key, a wrong type or a number
given as a string is refused. `outcome` is `"target_npc_dead"`, `"max_ticks"`,
`"player_dead"`,
`"logged_out"`, `"stopped"`, `"failed"` or `"flee"`. When `outcome` is `"flee"`,
`reason` is `"out_of_food"`, `"out_of_prayer"` or `"emergency_hp"`. `error` says
why a session `"failed"` (an unreadable policy, no game data) or why a Stop, a
pause or a reconnect ended the wait as `"stopped"`. The host never lets the
policy act on a friendly player (Vault accounts, a team's members, the
operator's friendly list), and it stops the session as soon as the script is
stopped or paused, so a paused script never fights. For practical staging,
sampling, ripcord and escape guidance, see
[Tuning scripts for `api.combat.neural`](../scripting/neural-combat.md).

**Gatherer.** The settings table accepts the Gatherer keys `skill`,
`woodcuttingResources`, `miningResources`, `fishingMethod`, `targetPreference`,
`tickMethod`, `location`, `site`, `customTile`, `radius`, `disposition`,
`bank` (`"Nearest"` or the name of a named bank), `baitTarget`, `buyTools`, `food`, `foodTarget`, `eatBelow`,
`coinTarget`, `reserveTeleport` (`"Off"`, or a spell name when `reserveCasts` is 1 or more), `reserveCasts`, `allowTeleports`,
`allowWilderness`, `allowDangerZones`, `deathPolicy` and `maxDeaths`. An
unknown key is refused. The value ends as `"stopped"`, `"blocked"` (with
`failure` and `counts`), `"refused"` or `"failed"`. `counts` has `yielded`,
`dropped`, `deposited`, `trips` and `xp`.

**Quests.** `api.questStatus` returns `ok` with `status` (`"notStarted"`,
`"inProgress"`, `"complete"` or `"unknown"`) and `as_of_sequence`, or `ok` as
`false` with `error`: `"invalid-args"`, `"snapshot-unavailable"`,
`"quest-tab-unbound"` or `"not-on-tab"`. `api.questPaths` returns a list of
rows with `id`, `display`, `journal`, `draft` and `stages`.
`api.questProgress` ends as `"done"` with a `row` or as `"refused"`.

## Paint canvas

`onPaint(ctx)` receives a context that records drawing operations. Call methods
with a colon. The context works only inside the call, and an old context
raises `canvas: onPaint context has expired`.

| Group | Members |
| --- | --- |
| Rectangles and text | `fillRect(x, y, w, h)`, `fillText(text, x, y)`, `measureText(text)`. |
| Paths | `beginPath()`, `closePath()`, `moveTo(x, y)`, `lineTo(x, y)`, `quadraticCurveTo(cpx, cpy, x, y)`, `arc(x, y, radius, start, end, counterclockwise?)`, `fill()`, `stroke()`, `clip()`. |
| State | `save()` and `restore()`. |
| Gradients | `createLinearGradient(x0, y0, x1, y1)` and `createRadialGradient(x0, y0, r0, x1, y1, r1)` return a gradient. `gradient:addColorStop(offset, color)` adds a stop. |
| Text properties | `fillStyle`, `strokeStyle`, `shadowColor`, `font`, `lineJoin`, `textAlign` and `textBaseline`. They hold strings. `fillStyle` may also hold a gradient of the same call. |
| Number properties | `lineWidth`, `shadowBlur`, `shadowOffsetX` and `shadowOffsetY`. |

`measureText` returns a table with `width`. Colors and fonts are CSS strings,
as in `"#40c040"`, `"rgba(0, 0, 0, 0.6)"` and `"12px sans-serif"`. One frame
holds at most 256 operations, and one text string at most 512 bytes. An error
in `onPaint`, such as a broken bound, does not stop the script. The frame shows
the message in red instead of your drawing. Any other property or method raises
`not impl: Canvas.<name>`. `fillText` with a fourth argument raises
`not impl: Canvas.fillText.maxWidth`.

## What the runtime does not have

The Luau runtime has no `api.hunt` namespace, no packet member, no catalog
helper compatibility and no snapshot or query tables. It has no `api.paint`
chrome (title, rows, buttons): a script draws with `onPaint`. A manifest
cannot ask for a capability. File scenarios use a separate `scenario` table
that is described in [luau-scenarios.md](../dev/luau-scenarios.md).
