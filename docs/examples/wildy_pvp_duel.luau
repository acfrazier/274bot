--!nonstrict
manifest {
    apiVersion = 2,
    name = "Wilderness PvP Duel",
    version = "0.3.2",
    author = "274bot",
    description = "Stage at Edgeville Bank, walk into the Wilderness arena, and fight using the bundled neural PvP policy (1v1 sparring or multi-account team fights).",
    category = "Combat",
    tags = { "pvp", "wilderness", "neural-combat", "example" },
    settings = {
        policy_path = {
            type = "string",
            default = "pvp",
            label = "Policy",
            help = "Neural policy: pvp (bundled PvP model), pve, or the path to a trained RLG2 file (.rlg).",
        },
        team = {
            type = "string",
            default = "",
            label = "Team (optional)",
            help = "Comma-separated allied account names for 2v2 or 4v4 squads. Leave blank for 1v1 sparring.",
        },
        arena_x = {
            type = "number",
            default = 3128,
            min = 2944,
            max = 3391,
            label = "Arena X",
            help = "Edgeville Wilderness staging X tile (default 3128, clear of NPC spawns).",
        },
        arena_z = {
            type = "number",
            default = 3558,
            min = 3525,
            max = 3967,
            label = "Arena Z",
            help = "Edgeville Wilderness staging Z tile (default 3558, level 4-5 Wilderness).",
        },
        stochastic = {
            type = "boolean",
            default = true,
            label = "Stochastic sampling",
            help = "Keep on for PvP so switches, prayers, and specs vary instead of repeating one fixed loop.",
        },
        temperature = {
            type = "number",
            default = 0.8,
            min = 0.1,
            max = 2.0,
            label = "Temperature",
            help = "Sampling temperature when Stochastic sampling is on (0.7-1.0 recommended for PvP).",
        },
        max_ticks = {
            type = "number",
            default = 200,
            min = 20,
            max = 600,
            label = "Max fight ticks",
            help = "Maximum ticks per round before returning to Edgeville Bank.",
        },
        flee_hp_pct = {
            type = "number",
            default = 30,
            min = 1,
            max = 100,
            label = "Flee HP %",
            help = "Ripcord when out of food and HP% is at or below this threshold.",
        },
        emergency_hp = {
            type = "number",
            default = 18,
            min = 1,
            max = 99,
            label = "Emergency HP",
            help = "Ripcord when out of food and Hitpoints are at or below this value.",
        },
        food = { type = "string", default = "Shark", label = "Food" },
        food_count = { type = "number", default = 4, min = 1, max = 20, label = "Food count" },
        rounds = { type = "number", default = 1, min = 1, max = 50, label = "Rounds" },
    },
    capabilities = {},
}

-- Modeled on `crates/host-play/examples/neural_wildy_duel.rs` (Pure Hybrid
-- Edgeville Wilderness deathmatch).
--
-- Before running a 1v1 spar between two of your own vault accounts:
--   1. Open General config -> Combat and UNTICK "Treat vault profiles as friendly"
--      (otherwise the host masks out your other vault accounts as friendly).
--   2. For 2v2 or 4v4 squads, keep allies in the `Team` setting — team members
--      are automatically protected by the host's FriendlySet.
--
-- The script owns banking, staging, escape south across the Wilderness ditch
-- (z <= 3520), and prayer cleanup; `api.combat.neural` owns every tick of the
-- tribrid fight (overhead switches, gear swaps, combo eating, and specs).

local EDGEVILLE_BANK = { x = 3094, z = 3493, level = 0 }
local SAFE_DITCH_Z = 3520
local PROTECT_MAGIC_BUTTON = 5621
local PROTECT_MISSILES_BUTTON = 5622
local PROTECT_MELEE_BUTTON = 5623
local VARROCK_TELEPORT_BUTTON = 1164
local GATHER_WAIT = 60

-- Level-81 Pure Hybrid kit trained into the bundled `pvp` model
-- (`neural_wildy_duel_support/slot_kit_kit.rs`). Every piece is withdrawn if
-- available in the bank so partial or budget kits still run cleanly.
local KIT = {
    worn = {
        "Wizard hat",
        "Amulet of strength",
        "Magic shortbow",
        "Zamorak monk top",
        "Zamorak monk bottom",
        "Climbing boots",
    },
    ammo = { name = "Rune arrow", qty = 200 },
    switches = {
        { "Dragon dagger", 1 },
        { "Rune scimitar", 1 },
        { "Staff of fire", 1 },
    },
    runes = {
        { "Air rune", 400 },
        { "Blood rune", 80 },
        { "Water rune", 200 },
        { "Earth rune", 200 },
        { "Nature rune", 60 },
    },
    sustain = {
        { "Cooked karambwan", 2 },
        { "Prayer potion(4)", 1 },
    },
}

local state = {
    role = 0,
    round = 0,
    status = "Starting",
    outcome = "-",
    policy = "pvp",
}

local function here(api)
    local x, z, level = api.status.tile()
    if x == nil then return nil end
    return { x = x, z = z, level = level }
end

local function distance(a, b)
    return math.max(math.abs(a.x - b.x), math.abs(a.z - b.z))
end

local function inWilderness(tile)
    return tile ~= nil and tile.level == 0 and tile.z > SAFE_DITCH_Z
end

local function waitUntil(api, ticks, done)
    for _ = 1, ticks do
        if done() then return true end
        api.wait()
    end
    return done()
end

local function splitList(text)
    local out = {}
    for part in string.gmatch(text, "[^,]+") do
        local trimmed = string.match(part, "^%s*(.-)%s*$")
        if trimmed ~= "" then table.insert(out, trimmed) end
    end
    return out
end

local function walkWildy(api, tile, radius)
    local opts = { allow_wilderness = true, allowDangerZones = true }
    local res = if radius
        then api.walk.near(tile.x, tile.z, tile.level, radius, opts)
        else api.walk.to(tile.x, tile.z, tile.level, opts)
    return res.ok
end

local function joinOptionalTeam(api)
    local roster = splitList(api.settings.str("team"))
    if #roster == 0 then
        state.role = 1
        return
    end
    local seat = api.team.join(roster)
    while seat == nil do
        api.wait()
        seat = api.team.join(roster)
    end
    state.role = seat.role
end

local function leaveOptionalTeam(api)
    local teamState = api.team.state()
    if teamState == nil then return end
    if teamState.isLeader then api.team.lead() end
    api.team.leave()
end

local function takeItem(api, name, want)
    for _ = 1, 25 do
        local have = api.inventory.count(name)
        if have >= want then return true end
        if (api.bank.count(name) or 0) == 0 then return false end
        local missing = want - have
        local step = if missing >= 10 then 10 elseif missing >= 5 then 5 else 1
        api.bank.withdraw(name, "Withdraw-" .. step)
        waitUntil(api, 6, function() return api.inventory.count(name) > have end)
    end
    return api.inventory.count(name) >= want
end

local function takeStack(api, name, want)
    if api.inventory.count(name) >= want or api.equipment.count(name) >= want then return true end
    if (api.bank.count(name) or 0) == 0 then return false end
    api.bank.withdraw(name, "Withdraw-All")
    return waitUntil(api, 6, function() return api.inventory.count(name) > 0 end)
end

local function wearItem(api, name)
    if api.equipment.count(name) > 0 then return true end
    if api.inventory.count(name) == 0 then return false end
    api.equipment.wear(name)
    return waitUntil(api, 6, function() return api.equipment.count(name) > 0 end)
end

local function bankAndKit(api)
    state.status = "Banking at Edgeville"
    local tile = here(api)
    if tile == nil or distance(tile, EDGEVILLE_BANK) > 10 then
        walkWildy(api, EDGEVILLE_BANK, 3)
    end
    if api.bank.openNearest().status ~= "done" then
        api.log("Could not open Edgeville bank; retrying")
        return false
    end
    api.bank.depositAll()

    for _, name in ipairs(KIT.worn) do
        if api.equipment.count(name) == 0 then takeItem(api, name, 1) end
    end
    takeStack(api, KIT.ammo.name, KIT.ammo.qty)
    api.bank.close()

    for _, name in ipairs(KIT.worn) do wearItem(api, name) end
    wearItem(api, KIT.ammo.name)

    if api.bank.openNearest().status ~= "done" then return false end
    for _, row in ipairs(KIT.switches) do takeItem(api, row[1], row[2]) end
    for _, row in ipairs(KIT.runes) do takeStack(api, row[1], row[2]) end
    for _, row in ipairs(KIT.sustain) do takeItem(api, row[1], row[2]) end

    local foodName = api.settings.str("food", "Shark")
    local foodCount = math.max(1, math.floor(api.settings.num("food_count", 4)))
    if not takeItem(api, foodName, foodCount) and api.inventory.count(foodName) == 0 then
        api.bank.close()
        api.stop("Bank has no " .. foodName .. " for PvP sustain")
    end
    api.bank.close()
    return true
end

local function arenaTile(api)
    local baseX = math.floor(api.settings.num("arena_x", 3128))
    local baseZ = math.floor(api.settings.num("arena_z", 3558))
    local offset = (math.max(1, state.role) - 1) * 2
    return { x = baseX + offset, z = baseZ, level = 0 }
end

local function waitForSquad(api)
    if api.team.state() == nil then return end
    state.status = "Waiting for squad"
    api.team.signal("pvp_ready", { round = state.round, ready = true })
    local started = api.status.tick()
    while api.status.tick() - started < GATHER_WAIT do
        local teamState = api.team.state()
        if teamState == nil then return end
        local allReady = true
        for _, member in ipairs(teamState.members) do
            if member.state == "active" then
                local sig = api.team.get("pvp_ready", member.role)
                if not sig or sig.round ~= state.round or not sig.ready then
                    allReady = false
                    break
                end
            end
        end
        if allReady then return end
        api.wait()
    end
end

local function escapeToBank(api, why)
    state.status = "Escaping: " .. why
    api.log("Leaving Wilderness:", why)
    local tile = here(api)
    if inWilderness(tile) and tile.z <= 3680 then
        -- Below level 20 Wilderness, try a one-click Varrock teleport if runes are present.
        if api.inventory.count("Law rune") >= 1
            and api.inventory.count("Air rune") >= 3
            and (api.inventory.count("Fire rune") >= 1 or api.inventory.count("Staff of fire") >= 1 or api.equipment.count("Staff of fire") >= 1)
        then
            api.interface.button(VARROCK_TELEPORT_BUTTON)
            waitUntil(api, 6, function() return not inWilderness(here(api)) end)
        end
    end
    if inWilderness(here(api)) then
        walkWildy(api, EDGEVILLE_BANK, 3)
    end
    -- Drop overheads once safely south of the ditch.
    if not inWilderness(here(api)) then
        api.interface.button(PROTECT_MAGIC_BUTTON)
        api.interface.button(PROTECT_MISSILES_BUTTON)
        api.interface.button(PROTECT_MELEE_BUTTON)
    end
    walkWildy(api, EDGEVILLE_BANK, 3)
end

local function fightRound(api)
    state.round += 1
    if not bankAndKit(api) then return end

    local target = arenaTile(api)
    state.status = "Walking to Wilderness (" .. target.x .. "," .. target.z .. ")"
    if not walkWildy(api, target, 1) then
        api.log("Could not reach Wilderness arena tile; returning to bank")
        escapeToBank(api, "walk failed")
        return
    end

    waitForSquad(api)

    local policy = api.settings.str("policy_path", "pvp")
    if policy == "" then policy = "pvp" end
    state.policy = policy
    state.status = "Fighting (neural " .. policy .. ")"

    local res = api.combat.neural({
        policy = policy,
        stochastic = api.settings.bool("stochastic", true),
        temperature = api.settings.num("temperature", 0.8),
        maxTicks = math.floor(api.settings.num("max_ticks", 200)),
        fleeHpPct = math.floor(api.settings.num("flee_hp_pct", 30)),
        fleeOutOfPrayer = true,
        emergencyHp = math.floor(api.settings.num("emergency_hp", 18)),
    })

    state.outcome = if res.reason then res.outcome .. ":" .. res.reason else res.outcome
    api.log("PvP round", state.round, res.outcome, res.reason, res.ticks, res.error)

    if res.outcome == "player_dead" then
        leaveOptionalTeam(api)
        api.stop("Died in Wilderness round " .. state.round)
    end
    escapeToBank(api, state.outcome)
end

local function checkAccount(api)
    local prayer = api.stat("prayer")
    if prayer and prayer.base < 43 then
        api.stop("Wilderness PvP Duel needs at least 43 Prayer for overhead switches")
    end
    local hp = api.stat("hitpoints")
    if hp and hp.base < 40 then
        api.stop("Wilderness PvP Duel needs at least 40 Hitpoints")
    end
end

return {
    tick = function(api: Api)
        if state.role == 0 then
            if type(api.combat.neural) ~= "function" then
                api.stop("Wilderness PvP Duel requires a build with neural-combat enabled")
            end
            joinOptionalTeam(api)
            checkAccount(api)
        end
        local maxRounds = math.max(1, math.floor(api.settings.num("rounds", 1)))
        while state.round < maxRounds do
            fightRound(api)
            api.wait()
        end
        leaveOptionalTeam(api)
        api.stop("Finished " .. state.round .. " Wilderness PvP round(s)")
    end,
    onPaint = function(ctx: PaintContext)
        ctx.fillStyle = "rgba(0, 0, 0, 0.65)"
        ctx.fillRect(8, 8, 260, 66)
        ctx.fillStyle = "#ffffff"
        ctx.font = "12px sans-serif"
        ctx.fillText("Wildy PvP Duel  round " .. state.round .. "  (" .. state.policy .. ")", 16, 26)
        ctx.fillText(state.status, 16, 42)
        ctx.fillText("last outcome: " .. state.outcome, 16, 58)
    end,
    onStop = function(reason: string)
        api.log("Stopped:", reason, "rounds", state.round)
    end,
}
