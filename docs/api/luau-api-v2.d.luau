-- Luau script API v2: type declarations for the Luau runtime.
--
-- Checked in by hand. `crates/script-luau/tests/type_declarations.rs` compares
-- the `declare api` block below with the member table of the runtime, member
-- by member and signature by signature, so a member cannot be added, removed
-- or retyped in the runtime without this file changing.
--
-- A Luau language server that loads definition files takes this file as one.
-- The stock `luau-analyze` has no such option; it checks a script after these
-- declarations are pasted above it as `local` declarations.
--
-- Not declared here, because the runtime has no such member: any `api.hunt`,
-- a packet API, a `require`, and every JS-only helper. The `scenario` global of
-- scenario files is described in docs/dev/scenario.d.luau.
--
-- Each member carries its call class in parentheses:
--   Read     reads the game state lent to the current entry (`tick`, `onPaint`)
--   Request  makes one host call that returns at once
--   Await    makes one host call and suspends `tick` until it settles
--   Output   writes script output

export type Tile = { x: number, z: number, level: number }

-- A tile that `api.route.inspect` and `api.inventory.useOnLoc` read. A missing
-- `level` is 0 for `api.route.inspect` and the player's current level for
-- `api.inventory.useOnLoc`.
export type TileInput = { x: number, z: number, level: number? }

-- manifest -----------------------------------------------------------------

export type ShowIf = { key: string, anyOf: { string } }

export type BooleanSetting = {
    type: "boolean",
    default: boolean,
    label: string?,
    group: string?,
    help: string?,
    showIf: ShowIf?,
}

export type NumberSetting = {
    type: "number",
    default: number,
    min: number?,
    max: number?,
    label: string?,
    group: string?,
    help: string?,
    showIf: ShowIf?,
}

export type StringSetting = {
    type: "string",
    default: string,
    options: { string }?,
    optionLabels: { [string]: string }?,
    optionsFrom: ("loadouts" | "named-banks")?,
    label: string?,
    group: string?,
    help: string?,
    showIf: ShowIf?,
}

export type StringListSetting = {
    type: "string[]",
    default: { string },
    options: { string }?,
    optionLabels: { [string]: string }?,
    optionsFrom: ("loadouts" | "named-banks")?,
    label: string?,
    group: string?,
    help: string?,
    showIf: ShowIf?,
}

export type TileSetting = {
    type: "tile",
    default: Tile,
    label: string?,
    group: string?,
    help: string?,
    showIf: ShowIf?,
}

export type SettingDef = BooleanSetting | NumberSetting | StringSetting | StringListSetting | TileSetting

-- The closed literal table that follows the first statement `manifest`.
-- `apiVersion` must be the integer 2 (Luau has no numeric literal types).
-- `capabilities` must be empty: the Luau API has no packet member.
export type ScriptManifest = {
    apiVersion: number,
    name: string,
    version: string,
    author: string,
    description: string,
    category: string,
    tags: { string },
    settings: { [string]: SettingDef },
    capabilities: {},
}

-- The host reads this statement without a VM and erases it before the script
-- runs. The declaration exists for the type checker only.
declare function manifest(definition: ScriptManifest): ()

-- walk ---------------------------------------------------------------------

-- `allowDangerZones` lets the walk cross a zone that the walk guard would
-- refuse; the path-risk bound still applies.
export type WalkOptions = {
    allow_teleports: boolean?,
    allow_wilderness: boolean?,
    allow_bank_fetch: boolean?,
    allowDangerZones: boolean?,
}

export type AbortReason = "reset" | "superseded" | "terminated" | "user-input" | "parent-aborted"

-- The result of `walk.to` and `walk.near`. `ok` is `not failed`. A walk that a
-- session reset ended carries `aborted` and none of the position fields.
export type WalkResult = {
    ok: boolean,
    failed: boolean,
    x: number?,
    z: number?,
    level: number?,
    radius: number?,
    blocked: boolean?,
    no_path: boolean?,
    allow_teleports: boolean?,
    cancel_reason: ("none" | "user-input")?,
    request_id: number?,
    generation: number?,
    seq: number?,
    aborted: AbortReason?,
}

-- world reads --------------------------------------------------------------

-- `level` is the current (boosted or drained) level; `base` is the real level.
export type StatRow = { level: number, base: number, xp: number }

-- One occupied backpack or worn slot. `name` is "" when the host has none.
export type ItemRow = { id: number, name: string, count: number, slot: number }

-- Every key is optional. `name` ignores case. `radius` is the largest
-- Chebyshev distance from the player, in tiles.
export type EntityFilter = { name: string?, id: number?, radius: number? }

-- `tile` is the south-west tile of the NPC's server position.
export type NpcRow = {
    index: number,
    id: number,
    name: string,
    tile: Tile,
    hp: number,
    maxHp: number,
    inCombat: boolean,
}

export type LocRow = { id: number, name: string, tile: Tile }
export type GroundRow = { id: number, name: string, count: number, tile: Tile }

-- team ---------------------------------------------------------------------

-- The result of `team.join`: the joiner's 1-based role in the sorted roster
-- and the roster size.
export type TeamSeat = { role: number, size: number }

export type TeamMember = { name: string, role: number, state: "active" | "suspended" | "absent" }

-- `leader` is the role of the lead member, nil when no member is active.
export type TeamState = {
    role: number,
    size: number,
    leader: number?,
    isLeader: boolean,
    members: { TeamMember },
}

-- `scope` defaults to "member". Only a "team" signal can latch; a latched
-- signal outlives its writer until every member is absent.
export type SignalOptions = { scope: ("member" | "team")?, latch: boolean? }

-- shop ---------------------------------------------------------------------

-- `quantity` is a delta: it buys that many more units on top of what is held.
export type ShopBuyRequest = { keeper: string, item: string, quantity: number }

-- `refusal` names why fewer units landed than asked: "coins", "stock" or
-- "space", a name that matches no keeper or item, or a failure or abort text.
export type ShopBuyResult = { bought: number, held: number, refusal: string? }

-- bank ---------------------------------------------------------------------

export type OpenBoothOptions = { name: string?, action: string? }
export type OpenStandOptions = { name: string?, stand_op: number?, choose: string? }

export type WithdrawXRequest = {
    name: string,
    count: number,
    bank_item_id: number,
    lands_as_id: number,
    action: string,
    bank_generation: number,
}

-- The result of `bank.openNearest`, `bank.depositAll` and `bank.close`.
-- `reason` is set for `refused` and `aborted`. `value` is set when `has_value`.
export type BankResult = {
    status: "done" | "failed" | "refused" | "aborted",
    has_value: boolean,
    value: any?,
    reason: string?,
}

-- route and puzzle ---------------------------------------------------------

export type AvoidRect = { minX: number, maxX: number, minZ: number, maxZ: number, level: number? }

-- `request_id` must be 0 or nil. `avoid` holds at most 16 rectangles.
export type InspectRouteOptions = {
    allow_teleports: boolean?,
    allow_wilderness: boolean?,
    allow_bank_fetch: boolean?,
    avoid: { AvoidRect }?,
    max_expansions: number?,
    request_id: number?,
}

export type RouteHop = {
    kind: string,
    locId: number,
    locName: string,
    action: string,
    option: number,
    ticks: number,
    from: Tile,
    to: Tile,
}

export type RouteInspectResult = {
    seq: number,
    generation: number,
    request_id: number,
    ok: boolean,
    reason: string,
    bank_planned: boolean,
    ticks: number,
    hops: { RouteHop },
}

export type PuzzleItem = { id: number, slot: number, count: number, component_id: number }

export type PuzzleBoard = {
    component_id: number,
    size: number,
    generation: number,
    items: { PuzzleItem },
}

-- combat -------------------------------------------------------------------

-- One box a combat target must stand in. All five keys are required.
export type AreaBox = { min_x: number, min_z: number, max_x: number, max_z: number, level: number }

-- Exactly one key.
export type CombatTarget = {
    npc: (string | { string })?,
    npcId: (number | { number })?,
    attackers: ("npcs" | "players" | "any")?,
    player: string?,
}

export type CombatRequest = {
    target: CombatTarget,
    pick: ("nearest" | "random" | "lowestHealth")?,
    notTargetingOthers: boolean?,
    area: (AreaBox | { AreaBox })?,
    radius: number?,
    lostRadius: number?,
    style: ("melee" | "ranged" | "magic")?,
    meleeMode: ("accurate" | "aggressive" | "defensive" | "controlled")?,
    rangedMode: ("accurate" | "rapid" | "longRange")?,
    spells: { string }?,
    fallbackSpells: boolean?,
    prayer: boolean?,
    food: boolean?,
    potions: boolean?,
    retaliate: boolean?,
    budgetTicks: number?,
    pvp: boolean?,
}

export type CombatReport = {
    ["end"]: "killed" | "target-gone" | "no-target" | "budget" | "died" | "aborted",
    reason: string?,
    npcType: number,
    ticks: number,
    swings: number,
    casts: number,
    damageTaken: number,
    food: number,
    prayerDoses: number,
    boostDoses: number,
    antifireDoses: number,
    protectSwitches: number,
    pvpSource: ("request" | "global" | "both")?,
}

-- `value["end"]` tells which fields exist: `fought` has `report`,
-- `interrupted` has `cause`, `refused` and `failed` have `reason`.
export type CombatEnd = {
    ["end"]: "fought" | "stopped" | "interrupted" | "refused" | "failed",
    token: number,
    report: CombatReport?,
    cause: ("pause" | "died" | "reconnect" | "user-input")?,
    reason: string?,
}

-- `done` has `value`. `refused` and `aborted` have `reason`.
export type CombatOutcome = {
    kind: "done" | "refused" | "aborted",
    value: CombatEnd?,
    reason: string?,
}

-- neural combat -------------------------------------------------------------
-- `api.combat.neural` exists only in a build with the `neural-combat` feature.

-- The policy path, sampling and stop conditions of one neural combat session.
-- `stochastic` defaults to `true`; `temperature` defaults to `1.0`.
export type NeuralCombatRequest = {
    -- `"pve"` (bundled PvE model), `"pvp"` (bundled PvP model) or the path to an `RLG3`, `RLG2`, or `RLG1` checkpoint. Not empty.
    policy: string,
    stochastic: boolean?,
    -- Finite and above 0.
    temperature: number?,
    -- Ends the session when an npc of this type id dies (`1160` is the second Kalphite Queen form).
    stopOnNpcDead: number?,
    -- Ends the session after this many game ticks. Above 0.
    maxTicks: number?,
    -- Ripcord: flee before policy dispatch when food is empty and HP% <= this integer (`1..=100`).
    fleeHpPct: number?,
    -- Ripcord: flee before policy dispatch when Prayer potion doses are empty and Prayer <= 5 (counts Prayer potions only; Super Restore is not counted).
    fleeOutOfPrayer: boolean?,
    -- Ripcord: flee before policy dispatch when food is empty and Hitpoints <= this integer (`1..=255`).
    emergencyHp: number?,
    -- Mask out all equipment switches (`equip_op 1..=4`) so quest-pinned weapons remain equipped.
    lockEquipSwitches: boolean?,
}

-- `reason` names which ripcord tripped when `outcome == "flee"`.
-- `error` says why a session failed to start or step, or why a Stop, a pause or
-- a reconnect ended the wait.
export type NeuralCombatOutcome = {
    outcome: "target_npc_dead" | "max_ticks" | "player_dead" | "logged_out" | "stopped" | "failed" | "flee",
    reason: ("out_of_food" | "out_of_prayer" | "emergency_hp")?,
    ticks: number,
    error: string?,
}

-- gatherer -----------------------------------------------------------------

export type GatherSettings = {
    skill: ("Woodcutting" | "Mining" | "Fishing")?,
    woodcuttingResources: { string }?,
    miningResources: { string }?,
    fishingMethod: string?,
    targetPreference: ("Best tier" | "Nearest")?,
    tickMethod: ("Off" | "Knife")?,
    location: ("Start" | "Site" | "Auto" | "Custom")?,
    site: string?,
    customTile: Tile?,
    radius: number?,
    disposition: ("Power" | "Bank")?,
    -- "Nearest" or the name of a named bank.
    bank: string?,
    baitTarget: number?,
    buyTools: boolean?,
    food: string?,
    foodTarget: number?,
    eatBelow: number?,
    coinTarget: number?,
    -- "Off", or a spell name when `reserveCasts` is 1 or more.
    reserveTeleport: string?,
    reserveCasts: number?,
    allowTeleports: boolean?,
    allowWilderness: boolean?,
    allowDangerZones: boolean?,
    deathPolicy: ("Stop" | "Recover")?,
    maxDeaths: number?,
}

export type GatherFailure = { code: string, message: string }
export type GatherCounts = { yielded: number, dropped: number, deposited: number, trips: number, xp: number }

-- `stopped` and `blocked` and `failed` carry `counts`. `blocked` also carries
-- `failure`. `refused` and `failed` carry `reason`.
export type GatherEnd = {
    ["end"]: "stopped" | "blocked" | "refused" | "failed",
    token: number,
    counts: GatherCounts?,
    failure: GatherFailure?,
    reason: string?,
}

export type GatherOutcome = {
    kind: "done" | "refused" | "aborted",
    value: GatherEnd?,
    reason: string?,
}

-- quests -------------------------------------------------------------------

export type QuestTabStatus = "notStarted" | "inProgress" | "complete" | "unknown"

-- `ok` true: `status` and `as_of_sequence`. `ok` false: `error`.
export type QuestStatusResult = {
    ok: boolean,
    status: QuestTabStatus?,
    as_of_sequence: number?,
    error: ("invalid-args" | "snapshot-unavailable" | "quest-tab-unbound" | "not-on-tab")?,
}

export type QuestPathRow = {
    id: string,
    display: string,
    journal: boolean,
    draft: boolean,
    stages: { string },
}

export type Truth3 = "true" | "false" | "unknown"

-- `state` is `known` (with `value`) or `unknown` (with `gap`).
export type Known = { state: "known" | "unknown", value: string?, gap: string? }

export type QuestProgressRow = {
    quest: string,
    display: string,
    colour: QuestTabStatus,
    stage: Known,
    complete: Truth3,
    rule: Known,
    flags: { { flag: string, truth: Truth3, count: number? } },
    evidence: { run: number, session: number, tick: number, sequence: number },
    journal_read: boolean,
    binding: string,
    role: string?,
}

export type QuestProgressEnd = {
    ["end"]: "done" | "refused",
    token: number,
    row: QuestProgressRow?,
    reason: string?,
}

export type QuestProgressOutcome = {
    kind: "done" | "refused" | "aborted",
    value: QuestProgressEnd?,
    reason: string?,
}

-- paint --------------------------------------------------------------------

export type TextMetrics = { width: number }

export type Gradient = {
    addColorStop: (self: Gradient, offset: number, color: string) -> (),
}

-- The context that `onPaint(ctx)` receives. It records at most 256 draw
-- operations for one frame on the 765 by 503 game image. Call methods with a
-- colon: `ctx:fillRect(0, 0, 10, 10)`. The context is valid only inside the
-- call. `fillText` takes no `maxWidth`.
export type PaintContext = {
    fillStyle: string | Gradient,
    strokeStyle: string,
    shadowColor: string,
    font: string,
    lineJoin: string,
    textAlign: string,
    textBaseline: string,
    lineWidth: number,
    shadowBlur: number,
    shadowOffsetX: number,
    shadowOffsetY: number,
    fillRect: (self: PaintContext, x: number, y: number, w: number, h: number) -> (),
    fillText: (self: PaintContext, text: string, x: number, y: number) -> (),
    measureText: (self: PaintContext, text: string) -> TextMetrics,
    beginPath: (self: PaintContext) -> (),
    closePath: (self: PaintContext) -> (),
    moveTo: (self: PaintContext, x: number, y: number) -> (),
    lineTo: (self: PaintContext, x: number, y: number) -> (),
    quadraticCurveTo: (self: PaintContext, cpx: number, cpy: number, x: number, y: number) -> (),
    arc: (self: PaintContext, x: number, y: number, radius: number, startAngle: number, endAngle: number, counterclockwise: boolean?) -> (),
    fill: (self: PaintContext) -> (),
    stroke: (self: PaintContext) -> (),
    clip: (self: PaintContext) -> (),
    save: (self: PaintContext) -> (),
    restore: (self: PaintContext) -> (),
    createLinearGradient: (self: PaintContext, x0: number, y0: number, x1: number, y1: number) -> Gradient,
    createRadialGradient: (self: PaintContext, x0: number, y0: number, r0: number, x1: number, y1: number, r1: number) -> Gradient,
}

-- acquire -------------------------------------------------------------------

export type AcquireMethod = "auto" | "bank" | "shop" | "ground" | "gather" | "craft"

export type AcquireOptions = {
    method: AcquireMethod?,
    allow_wilderness: boolean?,
    allow_teleports: boolean?,
    allow_bank_fetch: boolean?,
}

export type AcquireResult = {
    ok: boolean,
    complete: boolean,
    status: string,
    held: number,
    bought: number?,
    deposited: number?,
    steps: number?,
    coins: number?,
    trips: number?,
    reason: string?,
}

-- entries ------------------------------------------------------------------

-- The table that a script returns. `tick` is required. `onPaint` draws one
-- frame. `onStop` runs once when the script ends, with the stop reason.
-- `api` is also a global, so `onPaint` and `onStop` can use it.
export type ScriptEntry = {
    tick: (api: Api) -> (),
    onPaint: ((ctx: PaintContext) -> ())?,
    onStop: ((reason: string) -> ())?,
}

-- api ----------------------------------------------------------------------

declare api: {
    --- Write one log line: the values joined by tabs. (Output)
    log: (...any) -> (),
    --- Stop the script. The entry ends at the call; onStop runs once. (Request)
    stop: (reason: string?) -> never,
    --- Suspend tick until the next unheld game tick. (Await)
    wait: () -> (),
    settings: {
        --- The text setting `key`, or `fallback` ("" when absent). (Request)
        str: (key: string, fallback: string?) -> string,
        --- The number setting `key`, or `fallback` (0 when absent). (Request)
        num: (key: string, fallback: number?) -> number,
        --- The boolean setting `key`, or `fallback` (false when absent). (Request)
        bool: (key: string, fallback: boolean?) -> boolean,
    },
    status: {
        --- The game tick of the lent input. (Read)
        tick: () -> number,
        --- Whether the client is in game. (Read)
        inGame: () -> boolean,
        --- The player's x, z and level, or nil when the host has no tile. (Read)
        tile: () -> (number?, number?, number?),
        --- The run energy. (Read)
        runEnergy: () -> number,
        --- Whether run is on. (Read)
        runEnabled: () -> boolean,
        --- Whether the player is in combat. (Read)
        inCombat: () -> boolean,
        --- Whether the player animates. (Read)
        animating: () -> boolean,
        --- The player's name, or nil. (Read)
        name: () -> string?,
    },
    walk: {
        --- Walk to the exact tile and wait for the walk outcome. (Await)
        to: (x: number, z: number, level: number, options: WalkOptions?) -> WalkResult,
        --- Walk to within `radius` tiles and wait for the walk outcome. (Await)
        near: (x: number, z: number, level: number, radius: number, options: WalkOptions?) -> WalkResult,
        --- Queue a walk to the nearest packed bank stand. (Request)
        nearestBank: () -> (),
    },
    bank: {
        --- Open the nearest world bank; return its typed seat status and value. (Await)
        openNearest: () -> BankResult,
        --- Deposit all bankable backpack items; return the typed seat status and value. (Await)
        depositAll: () -> BankResult,
        --- Close the current bank; return the typed seat status and value. (Await)
        close: () -> BankResult,
        --- Queue opening the exact bank booth loc at `(x, z, level)` with `id`. (Request)
        openBooth: (x: number, z: number, level: number, id: number, options: OpenBoothOptions?) -> (),
        --- Queue opening a packed bank stand (`booth` or `npc`) at `(x, z, level)`. (Request)
        openStand: (x: number, z: number, level: number, kind: string, options: OpenStandOptions?) -> (),
        --- Queue closing the open bank interface immediately. (Request)
        closeNow: () -> (),
        --- Queue toggling bank withdraw-as-note mode. (Request)
        setNoteMode: (on: boolean) -> (),
        --- Queue depositing all copies of the named item into the open bank. (Request)
        deposit: (name: string) -> (),
        --- Queue withdrawing the named item from the open bank with `action`. (Request)
        withdraw: (name: string, action: string) -> (),
        --- Queue a host-owned counted bank withdrawal for the current bank generation. (Request)
        withdrawX: (request: WithdrawXRequest) -> (),
        --- The current bank session generation from the lent snapshot. (Read)
        generation: () -> number,
        --- Total units of one item in the open bank, or nil while no bank is observable. (Read)
        count: (nameOrId: string | number) -> number?,
    },
    dialog: {
        --- Queue the current dialog's Continue option. (Request)
        continue: () -> (),
        --- Queue a 1-based dialog option. (Request)
        answer: (option: number) -> (),
    },
    equipment: {
        --- Queue removing the named worn item. (Request)
        remove: (name: string) -> (),
        --- Queue wearing the named carried item. (Request)
        wear: (name: string) -> (),
        --- The occupied worn slots from the lent snapshot. (Read)
        items: () -> { ItemRow },
        --- Total units of one worn item, by name or id. (Read)
        count: (nameOrId: string | number) -> number,
    },
    interface: {
        --- Queue clicking the identified interface component. (Request)
        button: (component_id: number) -> (),
    },
    inventory: {
        --- Queue the named carried item's 1-based option. (Request)
        option: (name: string, option: number) -> (),
        --- Queue using one carried item on another by name. (Request)
        useOn: (source: string, target: string) -> (),
        --- The occupied backpack slots from the lent snapshot. (Read)
        items: () -> { ItemRow },
        --- Total units of one carried item, by name or id; noted copies count only by id. (Read)
        count: (nameOrId: string | number) -> number,
        --- The free backpack slots. (Read)
        free: () -> number,
        --- Queue using a carried item on a scene loc, named at `tile` or the nearest match. (Request)
        useOnLoc: (itemNameOrId: string | number, locNameOrId: string | number, tile: TileInput?) -> (),
    },
    loc: {
        --- Queue the loc option at the exact tile, without an id fallback. (Request)
        interact: (tile: Tile, action: string) -> (),
    },
    interact: {
        --- Queue one NPC action by name, optionally at an exact index. (Request)
        npc: (name: string, action: string, index: number?) -> (),
        --- Queue one loc action at the exact tile and loc id. (Request)
        loc: (x: number, z: number, level: number, action: string, id: number) -> (),
        --- Queue one ground-item action at the exact tile and item id. (Request)
        obj: (x: number, z: number, level: number, action: string, id: number) -> (),
        --- Queue one player action by name. (Request)
        player: (name: string, action: string) -> (),
        --- Queue one held-item action by exact item slot and target id. (Request)
        held: (name: string, action: string, slot: number, target_item_id: number) -> (),
        --- Queue one held-item action by item name and action label. (Request)
        heldByName: (name: string, action: string) -> (),
    },
    route: {
        --- Queue one route-inspection query between `from` and `to`. (Request)
        inspect: (from: TileInput, to: TileInput, options: InspectRouteOptions?) -> (),
        --- Read the latest route-inspection result from the lent snapshot, or nil. (Read)
        result: () -> RouteInspectResult?,
    },
    puzzle: {
        --- Queue sliding one piece on the open puzzle board under `generation`. (Request)
        move: (id: number, slot: number, component: number, generation: number) -> (),
        --- Read the open puzzle board from the lent snapshot, or nil. (Read)
        board: () -> PuzzleBoard?,
    },
    combat: {
        --- Run one native combat fight and return its typed outcome. (Await)
        fight: (request: CombatRequest) -> CombatOutcome,
        --- Run one host-owned neural combat session (feature `neural-combat`) and return its typed outcome. (Await)
        neural: (request: NeuralCombatRequest) -> NeuralCombatOutcome,
    },
    gather: {
        --- Run one native Gatherer session and return its typed outcome. (Await)
        run: (settings: GatherSettings?) -> GatherOutcome,
    },
    shop: {
        --- Buy from a named keeper and wait for the purchase receipt. (Await)
        buy: (request: ShopBuyRequest) -> ShopBuyResult,
    },
    team: {
        --- Queue joining the team of this roster; the role and size, or nil while the player's name is unknown. (Request)
        join: (roster: { string }) -> TeamSeat?,
        --- Queue leaving the team. (Request)
        leave: () -> (),
        --- Queue handing the lead to the next active member. (Request)
        lead: () -> (),
        --- The team as the hub reads now, or nil when not on a team. (Read)
        state: () -> TeamState?,
        --- Queue publishing a bounded signal; a nil value clears it. (Request)
        signal: (kind: string, value: any, options: SignalOptions?) -> (),
        --- The live signal of one member (default: this one) or of the team. (Read)
        get: (kind: string, roleOrAll: (number | "team")?) -> any,
    },
    --- The skill's level, base level and xp, or nil for an unknown skill. (Read)
    stat: (skill: string) -> StatRow?,
    --- The nearest matching NPCs, at most 64, nearest first. (Read)
    npcs: (filter: EntityFilter?) -> { NpcRow },
    --- The nearest matching locs, at most 64, nearest first. (Read)
    locs: (filter: EntityFilter?) -> { LocRow },
    --- The nearest matching ground stacks, at most 64, nearest first. (Read)
    ground: (filter: EntityFilter?) -> { GroundRow },
    --- Whether the loaded scene marks the tile walkable. (Read)
    walkable: (x: number, z: number, level: number?) -> boolean,
    --- Read one quest-tab row status from the lent snapshot. (Read)
    questStatus: (name: string) -> QuestStatusResult,
    --- Read the index of released quest Paths. (Read)
    questPaths: () -> { QuestPathRow },
    --- Run one owned quest progress read and return its typed progress page. (Await)
    questProgress: (quest: string) -> QuestProgressOutcome,
    --- Acquire an item via bank, ground spawn, shop, gather, or craft and return the receipt. (Await)
    acquire: (item: string, quantity: number?, opts: AcquireOptions?) -> AcquireResult,
    --- Dry-run the recipe DAG for an item without moving and return the plan or refusal. (Await)
    can_acquire: (item: string, quantity: number?, opts: AcquireOptions?) -> AcquireResult,
}

export type Api = typeof(api)
