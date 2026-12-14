--!nonstrict
manifest {
    apiVersion = 2,
    name = "Kalphite Queen team",
    version = "0.3.0",
    author = "274bot",
    description = "Four accounts kill the Kalphite Queen together. The script fetches the kit, ropes the gates and brings the team home; inside the chamber the neural combat policy fights.",
    category = "Combat",
    tags = { "boss", "team", "neural-combat", "example" },
    settings = {
        team = {
            type = "string",
            default = "",
            label = "Team",
            help = "The four account names, separated by commas. Use the same list on every account.",
        },
        policy_path = {
            type = "string",
            default = "pve",
            label = "Policy",
            help = "The neural combat policy: pve (bundled PvE model), pvp (bundled PvP model) or the path to a trained RLG2 file (.rlg). A build with the neural-combat feature runs it.",
        },
        food = { type = "string", default = "Shark", label = "Food" },
        foodCount = { type = "number", default = 12, min = 4, max = 16, label = "Food to carry" },
        loot = {
            type = "string",
            default = "Dragon,Kalphite",
            label = "Loot",
            help = "Pick up a drop whose name has one of these words, separated by commas.",
        },
        finish = {
            type = "boolean",
            default = false,
            label = "Finish",
            help = "Switch this on for one account. Every account then goes to the bank and stops.",
        },
    },
    capabilities = {},
}

-- Four accounts run this one file. Each needs a members world, Attack 60 (for the
-- dragon mace), Ranged 50, Prayer 37, 64 hitpoints and no skull. The kit and its
-- food match what the policy trained with. Lost City must be done
-- for the dragon mace.
--
-- The script walks and banks. It leaves the whole fight to `api.combat.neural`:
-- the policy holds the protection prayer, eats, swaps weapons at the form change
-- and spreads the team. The host never lets the policy hit a friendly player, and
-- it stops the policy at once when this script is stopped or paused. The policy
-- leaves its prayer on when it ends; it runs out at the bank.

-- Facts of the game content (kalphite_queen.rs2, kalphite_locs.rs2, the 289 maps).
local QUEEN_GROUND, QUEEN_FLYING = 1158, 1160
local BANK = { x = 3308, z = 3120, level = 0 }          -- the stand at the Shantay chest
local SURFACE_GATE = { x = 3227, z = 3108, level = 0 }  -- the tunnel mouth in the desert
local LAIR_GATE = { x = 3509, z = 9497, level = 2 }     -- down from the tunnel to the chamber
local CHAMBER_EXIT = { x = 3508, z = 9494, level = 0 }  -- the rope up, beside where the gate puts me
local NECK_GATHER = { x = 3506, z = 9494, level = 0 }   -- safe eastern neck outside Guardian huntrange=5 and KQ huntrange=15
local FLANK_TILES = {                                   -- 4 verified walkable flanks in m54_148.jm2 (all x<=3474 to break both Guardians' maxrange=20, near KQ spawn 3474..3478,9496..9500, all 6 pairs >5 tiles apart)
    { x = 3473, z = 9487, level = 0 },                  -- role 1: S
    { x = 3472, z = 9494, level = 0 },                  -- role 2: SW
    { x = 3473, z = 9500, level = 0 },                  -- role 3: NW
    { x = 3474, z = 9507, level = 0 },                  -- role 4: N
}
local SEARCH_TILES = {                                  -- verified walkable chamber search points in m54_148.jm2 when KQ wanders outside 15-tile view
    { x = 3476, z = 9496, level = 0 },
    { x = 3483, z = 9495, level = 0 },
}
local UPPER_EXIT = { x = 3483, z = 9509, level = 2 }    -- the way from the tunnel to the desert
local PROTECT_MAGIC_BUTTON = 5621                       -- prayer:prayer_protectfrommagic (interface.pack:5622)
local CAMELOT_TELEPORT_BUTTON = 1174                    -- magic:camelot_teleport (interface.pack:1174)
local ATTACK_STYLE_1_BUTTON = 3805                      -- combat_spiked:spiked1 -> ~set_attackstyle(1) (Pummel / Rapid, player_attackstyles.rs2:48)
local DUEL_RINGS = {
    "Ring of dueling(8)", "Ring of dueling(7)", "Ring of dueling(6)", "Ring of dueling(5)",
    "Ring of dueling(4)", "Ring of dueling(3)", "Ring of dueling(2)", "Ring of dueling(1)",
}
local PRAYER_POTS = {
    "Prayer potion(1)", "Prayer potion(2)", "Prayer potion(3)", "Prayer potion(4)",
}
local GATES = {
    surface = { tile = SURFACE_GATE, plain = 3827, roped = 3828 },
    lair = { tile = LAIR_GATE, plain = 3830, roped = 3831 },
}
local RESPAWN_MIN, RESPAWN_MAX = 50, 100                -- ticks until she is back after she dies

-- Choices of this script, not content.
local FIGHT_TICKS = 320      -- matches Base-40 KQ episode cap (handles slow RNG or 3-bot clutch)
local GATHER_WAIT = 100      -- ticks that the leader waits for a late member
local NECK_RUN_ENERGY = 30   -- recover above host auto-run threshold (>=20) before rushing the Guardian throat
local NECK_ENERGY_WAIT = 45  -- cap neck energy rest so the squad never stalls
local GATE_WAIT = 150        -- ticks that a member waits at a gate with no rope
local LOOT_TICKS = RESPAWN_MIN - 10  -- loot only this long after a kill: she returns after RESPAWN_MIN
local PICK_TICKS = 8
local RETURN_WAIT = RESPAWN_MAX + 20
local SEARCH_STEP = 20       -- ticks between chamber search hops when nobody sees KQ
local TRIP_TICKS = 3000
local FOOD_RESERVE = 3
local NEXT_KILL_FOOD = 10    -- bank safely between kills unless enough food remains for another full 2-form fight
local PRAYER_RESERVE = 5
local MIN_PARTY = 4

local KIT = {
    worn = {
        "Rune full helm", "Amulet of glory(4)", "Dragonhide body", "Dragonhide chaps",
        "Dragon vambraces", "Climbing boots", "Dragon mace",
    },
    optionalWorn = { "Ring of recoil" },
    ammoChoices = { "Rune arrow", "Adamant arrow" },
    carry = {
        { "Magic shortbow", 1 }, { "Super strength(4)", 1 }, { "Super attack(4)", 1 },
        { "Superantipoison(4)", 1 },
    },
    optionalCarry = {
        { "Super defence(4)", 1 }, { "Ranging potion(4)", 1 },
    },
    sustain = {
        { "Prayer potion(4)", 2 }, { "Cooked karambwan", 5 },
    },
}

-- What this account remembers. It stays when `tick` starts again after an error.
local my = {
    role = 0,           -- my place in the roster, 1 to 4
    trip = 0,           -- the trip that I prepare for or that I am on
    tripStart = 0,
    kills = 0,
    roper = false,      -- the order names me to rope the gates
    deadSince = 0,      -- the tick of my last kill, 0 when none on this trip
    out = false,        -- I left the bank on an order
    entered = false,    -- I completed the synchronized chamber rush-in on this trip
    praying = false,    -- I already raised Protect from Magic for this chamber entry
    ropes = 0,          -- ropes that I carry
    finish = false,     -- the team finishes. This never goes back to false.
    failures = 0,       -- trips in a row that ended without a kill
    lastStage = "",
    lastReady = false,
    outcome = "-",
    status = "Starting",
}

-- ---------------------------------------------------------------------------
-- Small helpers
-- ---------------------------------------------------------------------------
local function here(api)
    local x, z, level = api.status.tile()
    if x == nil then return nil end
    return { x = x, z = z, level = level }
end

local function distance(a, b) return math.max(math.abs(a.x - b.x), math.abs(a.z - b.z)) end

local function inLair(tile) return tile ~= nil and tile.x >= 3456 and tile.x < 3520 and tile.z >= 9472 and tile.z < 9536 end

-- Wait until `done()` holds, for `ticks` game ticks at most.
local function waitUntil(api, ticks, done)
    for _ = 1, ticks do
        if done() then return true end
        api.wait()
    end
    return done()
end

local function splitList(text)
    local words = {}
    for part in string.gmatch(text, "[^,]+") do
        local word = string.match(part, "^%s*(.-)%s*$")
        if word ~= "" then table.insert(words, word) end
    end
    return words
end

local function walkTo(api, tile, radius)
    local options = { allowDangerZones = true }
    local result = if radius then api.walk.near(tile.x, tile.z, tile.level, radius, options)
        else api.walk.to(tile.x, tile.z, tile.level, options)
    return result.ok
end

-- ---------------------------------------------------------------------------
-- The team: the hub owns who is in it, who leads and every signal.
-- ---------------------------------------------------------------------------
local function joinTeam(api)
    local roster = splitList(api.settings.str("team"))
    if #roster ~= 4 then api.stop("Set Team to four account names, separated by commas") end
    local seat = api.team.join(roster)
    while seat == nil do                              -- the player's name is not known yet
        api.wait()
        seat = api.team.join(roster)
    end
    my.role = seat.role
end

local function finishing(api)
    if not my.finish then
        if api.settings.bool("finish") then
            api.team.signal("finish", true, { scope = "team", latch = true })
            my.finish = true
        elseif api.team.get("finish", "team") then
            my.finish = true
        end
    end
    return my.finish
end

-- Tell the team where I am. Only a change goes out.
local function publish(api, stage, ready)
    if stage == my.lastStage and ready == my.lastReady then return end
    my.lastStage, my.lastReady = stage, ready
    api.team.signal("status", { trip = my.trip, stage = stage, ready = ready, ropes = my.ropes })
end

local function currentOrder(api)
    return api.team.get("order", "team") or { trip = 0, roper = 0 }
end

local function currentEngage(api)
    return api.team.get("engage", "team") or { trip = 0 }
end

local function leaderEngageDuty(api, waited)
    local state = api.team.state()
    if state == nil or not state.isLeader or finishing(api) then return end
    local ready, onTrip = 0, 0
    for _, member in ipairs(state.members) do
        if member.state == "active" then
            local status = api.team.get("status", member.role)
            if status and status.trip == my.trip then
                if status.stage == "gate" or status.stage == "neck" or status.stage == "lair" then
                    onTrip += 1
                end
                if status.stage == "neck" and status.ready then
                    ready += 1
                end
            end
        end
    end
    if ready >= 1 and (ready >= onTrip or waited >= GATHER_WAIT) then
        api.team.signal("engage", { trip = my.trip }, { scope = "team" })
    end
end

-- Only the leader does this: one order for the next trip, when enough members are ready.
local function leaderDuty(api, waited)
    local state = api.team.state()
    if state == nil or not state.isLeader or finishing(api) then return end
    local ready, active, roper = 0, 0, 0
    for _, member in ipairs(state.members) do
        if member.state == "active" then
            active += 1
            local status = api.team.get("status", member.role)
            if status and status.ready and status.trip == my.trip then
                ready += 1
                if roper == 0 and status.ropes >= 2 then roper = member.role end
            end
        end
    end
    if ready >= MIN_PARTY and roper ~= 0 and (ready == active or waited >= GATHER_WAIT) then
        api.team.signal("order", { trip = my.trip, roper = roper }, { scope = "team" })
    end
end

-- Active members of my trip (including me) currently at a gate, neck or in the lair.
local function partyOnTrip(api)
    local state = api.team.state()
    if state == nil then return 0 end
    local count = 0
    for _, member in ipairs(state.members) do
        local status = api.team.get("status", member.role)
        if member.state == "active" and status and status.trip == my.trip
            and (status.stage == "gate" or status.stage == "neck" or status.stage == "lair") then
            count += 1
        end
    end
    return count
end

-- A member of my trip other than me is at a gate or in the lair.
local function othersOnTrip(api)
    local state = api.team.state()
    if state == nil then return false end
    for _, member in ipairs(state.members) do
        local status = api.team.get("status", member.role)
        if member.role ~= my.role and member.state == "active" and status
            and status.trip == my.trip
            and (status.stage == "gate" or status.stage == "neck" or status.stage == "lair") then
            return true
        end
    end
    return false
end

-- Hand the lead on and leave: the rest of the team goes on without me.
local function leaveTeam(api)
    local state = api.team.state()
    if state ~= nil and state.isLeader then api.team.lead() end
    api.team.leave()
end

-- ---------------------------------------------------------------------------
-- The bank: the kit, the pass, the order
-- ---------------------------------------------------------------------------
-- Withdraw `want` of an item with the bank's own amounts (1, 5, 10).
local function take(api, name, want)
    for _ = 1, 40 do
        local have = api.inventory.count(name)
        if have >= want then return true end
        local missing = want - have
        local step = if missing >= 10 then 10 elseif missing >= 5 then 5 else 1
        if (api.bank.count(name) or 0) == 0 then return false end
        api.bank.withdraw(name, "Withdraw-" .. step)
        waitUntil(api, 6, function() return api.inventory.count(name) > have end)
    end
    return api.inventory.count(name) >= want
end

local function takeAll(api, name)
    if (api.bank.count(name) or 0) == 0 then return false end
    api.bank.withdraw(name, "Withdraw-All")
    return waitUntil(api, 6, function() return api.inventory.count(name) > 0 end)
end

local function wear(api, name)
    if api.equipment.count(name) > 0 then return true end
    api.equipment.wear(name)
    return waitUntil(api, 6, function() return api.equipment.count(name) > 0 end)
end

local function openBank(api)
    return api.bank.openNearest().status == "done"
end

local function checkAccount(api)
    if api.stat("prayer").base < 37 then api.stop("This account needs Prayer 37") end
    if api.stat("hitpoints").base < 64 then api.stop("This account needs 64 hitpoints") end
end

local function prepare(api)
    my.status = "Getting the kit"
    local tile = here(api)
    if tile == nil or distance(tile, BANK) > 12 then walkTo(api, BANK, 3) end
    if not openBank(api) then return false end
    api.bank.depositAll()
    for _, name in ipairs(KIT.worn) do
        if api.equipment.count(name) == 0 and not take(api, name, 1) then
            api.stop("The bank has no " .. name)
        end
    end
    for _, name in ipairs(KIT.optionalWorn) do
        if api.equipment.count(name) == 0 then take(api, name, 1) end
    end
    local ammo = nil
    for _, name in ipairs(KIT.ammoChoices) do
        if (api.bank.count(name) or 0) > 0 then
            takeAll(api, name)
            ammo = name
            break
        elseif api.equipment.count(name) + api.inventory.count(name) > 0 then
            ammo = name
            break
        end
    end
    if ammo == nil then api.stop("The bank has no " .. KIT.ammoChoices[1]) end
    local food = api.settings.str("food")
    local hpStat = api.stat("hitpoints")
    local needHeal = hpStat.base - hpStat.level
    if needHeal > 10 then
        take(api, food, math.min(4, math.ceil(needHeal / 20)))
    end
    local prayStat = api.stat("prayer")
    if prayStat.base - prayStat.level > 25 then
        for _, pot in ipairs(PRAYER_POTS) do
            if take(api, pot, 1) then break end
        end
    end
    api.bank.close()
    for _, name in ipairs(KIT.worn) do
        if not wear(api, name) then api.stop("This account cannot wear " .. name) end
    end
    for _, name in ipairs(KIT.optionalWorn) do
        if api.inventory.count(name) > 0 then wear(api, name) end
    end
    if api.inventory.count(ammo) > 0 then
        api.equipment.wear(ammo)
        waitUntil(api, 6, function() return api.inventory.count(ammo) == 0 end)
    end
    while api.inventory.count(food) > 0 and api.stat("hitpoints").level < api.stat("hitpoints").base - 5 do
        local before = api.inventory.count(food)
        api.interact.heldByName(food, "Eat")
        waitUntil(api, 4, function() return api.inventory.count(food) < before end)
    end
    for _ = 1, 4 do
        if api.stat("prayer").level >= api.stat("prayer").base - 15 then break end
        local sip = nil
        for _, pot in ipairs(PRAYER_POTS) do
            if api.inventory.count(pot) > 0 then sip = pot break end
        end
        if sip == nil then break end
        local before = api.stat("prayer").level
        api.interact.heldByName(sip, "Drink")
        waitUntil(api, 4, function() return api.stat("prayer").level > before end)
    end
    api.interface.button(ATTACK_STYLE_1_BUTTON)
    if not openBank(api) then return false end
    api.bank.depositAll()
    -- Withdraw in training slot order (MSB, boost/cure, prayer, karambwan, sharks)
    -- and put travel/escape items (Shantay pass, Camelot runes, dueling ring, ropes) last.
    for _, row in ipairs(KIT.carry) do take(api, row[1], row[2]) end
    for _, row in ipairs(KIT.optionalCarry) do
        if (api.bank.count(row[1]) or 0) >= row[2] then take(api, row[1], row[2]) end
    end
    for _, row in ipairs(KIT.sustain) do take(api, row[1], row[2]) end
    local wantCamelot = api.stat("magic").base >= 45
        and (api.bank.count("Air rune") or 0) >= 5
        and (api.bank.count("Law rune") or 0) >= 1
    local travelSlots = 4 + (if wantCamelot then 2 else 0)
    local foodCap = math.max(FOOD_RESERVE, api.inventory.free() - travelSlots)
    take(api, food, math.min(api.settings.num("foodCount"), foodCap))
    local pass = take(api, "Shantay pass", 1)
    if not pass then take(api, "Coins", 5) end
    if wantCamelot then
        take(api, "Air rune", 5)
        take(api, "Law rune", 1)
    end
    for _, ring in ipairs(DUEL_RINGS) do
        if take(api, ring, 1) then break end
    end
    my.ropes = (api.bank.count("Rope") or 0) >= 2 and take(api, "Rope", 2) and 2 or 0
    api.bank.close()
    if not pass then api.shop.buy({ keeper = "Shantay", item = "Shantay pass", quantity = 1 }) end
    if api.inventory.count("Shantay pass") == 0 then api.stop("No Shantay pass") end
    if api.inventory.count(food) < FOOD_RESERVE then api.stop("The bank has no " .. food) end
    return true
end

-- At the bank: get the kit, say "ready", wait for the order of the leader.
local function bankStage(api)
    my.out = false
    if finishing(api) then
        leaveTeam(api)
        api.stop(if api.settings.bool("finish") then "The team finished. Switch Finish off before the next start."
            else "The team finished at the bank")
    end
    if my.failures >= 3 then api.stop("Three trips in a row failed") end
    my.trip = math.max(my.trip, currentOrder(api).trip + 1)
    publish(api, "bank", false)
    if not prepare(api) then return false end
    local order = currentOrder(api)
    if order.trip >= my.trip then my.trip = order.trip + 1 end   -- the team left without me
    local started = api.status.tick()
    while true do
        if finishing(api) then return false end
        order = currentOrder(api)
        if order.trip == my.trip then break end
        my.status = "Ready for trip " .. my.trip
        publish(api, "bank", true)
        leaderDuty(api, api.status.tick() - started)
        api.wait()
    end
    my.out, my.entered, my.praying, my.tripStart, my.deadSince = true, false, false, api.status.tick(), 0
    my.roper = order.roper == my.role
    publish(api, "gate", false)
    return true
end

-- ---------------------------------------------------------------------------
-- The way down: two gates that need a rope
-- ---------------------------------------------------------------------------
local function ropedAt(api, gate)
    for _, loc in ipairs(api.locs({ id = gate.roped, radius = 4 })) do
        if loc.tile.x == gate.tile.x and loc.tile.z == gate.tile.z then return true end
    end
    return false
end

-- Go through one gate: the roper ropes it, the others wait for the rope.
local function passGate(api, gate, arrived)
    my.status = "At a gate"
    if not walkTo(api, gate.tile, 1) then return false end
    local waited = 0
    while not ropedAt(api, gate) do
        if my.roper and api.inventory.count("Rope") > 0 then
            api.inventory.useOnLoc("Rope", gate.plain, gate.tile)
            waitUntil(api, 6, function() return ropedAt(api, gate) end)
        else
            api.wait()
            waited += 1
            if waited > GATE_WAIT or finishing(api) then return false end
        end
    end
    for _ = 1, 4 do
        if arrived(here(api)) then return true end
        if not ropedAt(api, gate) then return false end
        api.loc.interact(gate.tile, "Climb-down")
        if waitUntil(api, 8, function() return arrived(here(api)) end) then return true end
    end
    return arrived(here(api))
end

local function goDown(api)
    local tile = here(api)
    if tile ~= nil and not inLair(tile) then
        if not passGate(api, GATES.surface, inLair) then return false end
    end
    tile = here(api)
    if tile ~= nil and tile.level == 2 then
        publish(api, "gate", false)
        if not passGate(api, GATES.lair, function(at) return at ~= nil and inLair(at) and at.level == 0 end) then
            return false
        end
    end
    return true
end

-- ---------------------------------------------------------------------------
-- The chamber: the policy fights; the script loots, counts and decides
-- ---------------------------------------------------------------------------
local function aliveQueen(list)
    for _, npc in ipairs(list) do
        if npc.maxHp == 0 or npc.hp > 0 then return npc end
    end
    return nil
end

local function findQueen(api)
    return aliveQueen(api.npcs({ id = QUEEN_GROUND })) or aliveQueen(api.npcs({ id = QUEEN_FLYING }))
end

local function reportQueen(api, queen)
    if queen == nil then
        api.team.signal("queen", nil, { scope = "team" })
    else
        api.team.signal("queen", { trip = my.trip, x = queen.tile.x, z = queen.tile.z }, { scope = "team" })
    end
end

local function currentQueen(api)
    local q = api.team.get("queen", "team")
    if q ~= nil and q.trip == my.trip and q.x ~= nil and q.z ~= nil then
        return { x = q.x, z = q.z, level = 0 }
    end
    return nil
end

local function hasPrayerPotion(api)
    for _, item in ipairs(api.inventory.items()) do
        if string.find(item.name, "Prayer potion", 1, true) then return true end
    end
    return false
end

local function leaveReason(api)
    if finishing(api) then return "the team finishes" end
    local food = api.inventory.count(api.settings.str("food")) + api.inventory.count("Cooked karambwan")
    if food <= FOOD_RESERVE then return "food is low" end
    if my.deadSince > 0 and food < NEXT_KILL_FOOD then
        return "restocking after kill (" .. food .. " food left)"
    end
    if api.stat("prayer").level <= PRAYER_RESERVE and not hasPrayerPotion(api) then return "prayer is empty" end
    if api.status.tick() - my.tripStart > TRIP_TICKS then return "the trip is long" end
    if my.deadSince > 0 and partyOnTrip(api) < MIN_PARTY then return "squad regrouping at bank" end
    if my.kills > 0 and not othersOnTrip(api) then return "no other member is here" end
    return nil
end

local function wanted(name, words)
    local lower = string.lower(name)
    for _, word in ipairs(words) do
        if string.find(lower, string.lower(word), 1, true) then return true end
    end
    return false
end

-- While she is dead she cannot attack: pick up what lies near, for a bounded time.
local function loot(api)
    local words = splitList(api.settings.str("loot"))
    local tried = {}
    while api.status.tick() < my.deadSince + LOOT_TICKS and api.inventory.free() > 0 do
        local picked = false
        for _, row in ipairs(api.ground({ radius = 14 })) do
            local key = row.tile.x .. ":" .. row.tile.z .. ":" .. row.id
            if not tried[key] and wanted(row.name, words) then
                tried[key] = true
                local before = api.inventory.count(row.id)
                api.interact.obj(row.tile.x, row.tile.z, row.tile.level, "Take", row.id)
                waitUntil(api, PICK_TICKS, function() return api.inventory.count(row.id) > before end)
                picked = true
                break
            end
        end
        if not picked then return end
    end
end

-- One fight, handed to the neural policy. It ends on her second form's death.
local function fightOnce(api)
    my.status = "Fighting"
    publish(api, "lair", false)
    local policy = api.settings.str("policy_path")
    if policy == "" then policy = "pve" end                -- "pvp" or a custom .rlg path also work
    local result = api.combat.neural({
        policy = policy,
        stochastic = false,
        stopOnNpcDead = QUEEN_FLYING,
        maxTicks = FIGHT_TICKS,
        fleeHpPct = 68,
        fleeOutOfPrayer = true,
        emergencyHp = 25,
    })
    my.outcome = if result.reason then result.outcome .. ":" .. result.reason else result.outcome
    api.log("neural", result.outcome, result.reason, result.ticks, result.error)
    if result.outcome == "target_npc_dead" then
        my.kills += 1
        my.failures = 0
        my.deadSince = api.status.tick()
        reportQueen(api, nil)
        waitUntil(api, 12, function() return #api.npcs({ id = QUEEN_FLYING }) == 0 end)
        loot(api)
    elseif result.outcome == "player_dead" then
        leaveTeam(api)
        api.stop("Died in the chamber. The items lie there; fetch them by hand.")
    end
    return result.outcome, result.reason
end

local function myFlankTile()
    return FLANK_TILES[my.role] or FLANK_TILES[1]
end

-- Gather at the safe eastern neck, recover run energy, raise Protect from Magic
-- before entering KQ's 15-tile attack range, and sprint straight to four spread flanks.
-- KQ's 100%-acc 31-max magic chains 10 tiles across the whole squad from x<=3493..3499,
-- whereas running past the melee-only Guardians at 2 tiles/tick takes minimal risk.
local function enterChamber(api)
    local tile = here(api)
    if tile == nil or not inLair(tile) or tile.level ~= 0 then return end
    if tile.x >= 3495 then
        if distance(tile, NECK_GATHER) > 2 then walkTo(api, NECK_GATHER, 2) end
        local started = api.status.tick()
        while currentEngage(api).trip < my.trip do
            if finishing(api) then return end
            local waited = api.status.tick() - started
            local rested = api.status.runEnergy() >= NECK_RUN_ENERGY or waited >= NECK_ENERGY_WAIT
            my.status = if rested then "Waiting for squad at neck" else "Resting run energy at neck"
            publish(api, "neck", rested)
            leaderEngageDuty(api, waited)
            if waited >= GATHER_WAIT then break end
            api.wait()
        end
        my.status = "Rushing into lair"
        publish(api, "lair", false)
        if not my.praying and api.stat("prayer").level > 0 then
            api.interface.button(PROTECT_MAGIC_BUTTON)
            api.wait()
            my.praying = true
        end
    end
    my.status = "Flanking KQ"
    local flanked = walkTo(api, myFlankTile(), 1)
    local after = here(api)
    if flanked or (after ~= nil and after.x <= 3482) then
        my.entered = true
    end
end

-- Stay in the chamber while the team can go on: fight each Queen that I see.
local function chamberStage(api)
    if not my.entered then enterChamber(api) end
    local waited, searchIdx, checkedQueen, staged = 0, my.role % #SEARCH_TILES, "", false
    while true do
        local why = leaveReason(api)
        if why then return why end
        local queen = findQueen(api)
        if queen then
            waited, checkedQueen, staged = 0, "", false
            my.deadSince = 0
            reportQueen(api, queen)
            local outcome, reason = fightOnce(api)
            if outcome == "flee" then
                return "ripcord flee (" .. (reason or "safety") .. ")"
            elseif outcome == "failed" or outcome == "logged_out" or outcome == "stopped" then
                return "the fight ended with " .. outcome
            end
        else
            local tile = here(api)
            local reported = currentQueen(api)
            local reportedKey = if reported then (reported.x .. ":" .. reported.z) else ""
            if tile ~= nil and reported ~= nil and reportedKey ~= checkedQueen and distance(tile, reported) > 8 then
                checkedQueen = reportedKey
                my.status = "Moving toward KQ"
                walkTo(api, reported, 5)
            elseif not staged and tile ~= nil and distance(tile, myFlankTile()) > 3 then
                staged = true
                my.status = "Staging on flank"
                walkTo(api, myFlankTile(), 1)
            else
                waited += 1
                if waited > RETURN_WAIT then return "she did not return" end
                local canSearch = my.deadSince == 0 or api.status.tick() >= my.deadSince + RESPAWN_MIN
                if canSearch and waited % SEARCH_STEP == 0 then
                    searchIdx = (searchIdx % #SEARCH_TILES) + 1
                    my.status = "Searching chamber for KQ"
                    walkTo(api, SEARCH_TILES[searchIdx], 2)
                else
                    my.status = "Waiting for her to return"
                    api.wait()
                end
            end
        end
    end
end

-- ---------------------------------------------------------------------------
-- The way home
-- ---------------------------------------------------------------------------
local function findDuelRing(api)
    for _, ring in ipairs(DUEL_RINGS) do
        if api.inventory.count(ring) > 0 then return ring end
    end
    return nil
end

-- Rub a Ring of dueling -> option 1 ("Al Kharid Duel Arena.", ring_of_dueling.rs2:7),
-- polling api.dialog.answer(1) across the p_delay(1) window until `arrived()` holds.
local function rubDuelRing(api, arrived)
    for _ = 1, 3 do
        if arrived(here(api)) then return true end
        local ring = findDuelRing(api)
        if ring == nil then return false end
        api.interact.heldByName(ring, "Rub")
        for _ = 1, 6 do
            api.wait()
            if arrived(here(api)) then return true end
            api.dialog.answer(1)
        end
    end
    return arrived(here(api))
end

-- Teleport out of the chamber so a ripcord flee never walks across the chamber on low HP.
-- Prefers 1-click Camelot teleport if runes are carried (no dialog for KQ's if_close to cancel),
-- otherwise falls back to Ring of dueling.
local function teleportOut(api)
    if api.stat("magic").level >= 45
        and api.inventory.count("Air rune") >= 5
        and api.inventory.count("Law rune") >= 1
    then
        for _ = 1, 3 do
            if not inLair(here(api)) then return true end
            api.interface.button(CAMELOT_TELEPORT_BUTTON)
            if waitUntil(api, 6, function() return not inLair(here(api)) end) then return true end
        end
    end
    return rubDuelRing(api, function(at) return not inLair(at) end)
end

local function climbOut(api, exitTile, arrived)
    for _ = 1, 5 do
        if arrived(here(api)) then return true end
        if walkTo(api, exitTile, 1) then api.loc.interact(exitTile, "Climb-up") end
        if waitUntil(api, 8, function() return arrived(here(api)) end) then return true end
    end
    return arrived(here(api))
end

-- Safely drop active protection prayer once outside the chamber without needing a varp read:
-- clicking Protect from Magic disables Magic immediately (or switches Missiles/Melee to Magic);
-- if prayer still drops over 4 ticks, one second click disables Magic cleanly.
local function dropPrayer(api)
    my.praying = false
    local p0 = api.stat("prayer").level
    if p0 <= 0 then return end
    api.interface.button(PROTECT_MAGIC_BUTTON)
    for _ = 1, 4 do api.wait() end
    if api.stat("prayer").level < p0 then
        api.interface.button(PROTECT_MAGIC_BUTTON)
    end
end

local function goHome(api, why)
    my.status = "Going home: " .. why
    api.log("Going back to the bank:", why)
    if my.kills == 0 then my.failures += 1 end
    publish(api, "home", false)
    if inLair(here(api)) and teleportOut(api) then
        dropPrayer(api)
        local at = here(api)
        if at ~= nil and distance(at, BANK) > 150 and findDuelRing(api) ~= nil then
            rubDuelRing(api, function(now) return now ~= nil and distance(now, BANK) <= 150 end)
        end
        my.out = false
        walkTo(api, BANK, 3)
        return
    end
    local tile = here(api)
    if tile ~= nil and tile.level == 0 and inLair(tile) then
        climbOut(api, CHAMBER_EXIT, function(at) return at ~= nil and (at.level == 2 or not inLair(at)) end)
        tile = here(api)
    end
    if tile ~= nil and tile.level == 2 and inLair(tile) then
        climbOut(api, UPPER_EXIT, function(at) return at ~= nil and not inLair(at) end)
    end
    if not inLair(here(api)) then dropPrayer(api) end
    my.out = false
    walkTo(api, BANK, 3)
end

-- ---------------------------------------------------------------------------
-- The entries
-- ---------------------------------------------------------------------------
local function trip(api)
    local tile = here(api)
    if tile ~= nil and inLair(tile) and tile.level == 0 then   -- started again inside the chamber
        goHome(api, chamberStage(api))
        return
    end
    if not my.out and not bankStage(api) then return end
    if not goDown(api) then
        goHome(api, "the gates did not open")
        return
    end
    goHome(api, chamberStage(api))
end

return {
    tick = function(api: Api)
        if my.role == 0 then
            if type(api.combat.neural) ~= "function" then
                api.stop("Kalphite Queen requires a build with neural-combat enabled")
            end
            joinTeam(api)
            checkAccount(api)
        end
        while true do
            trip(api)
            api.wait()
        end
    end,
    onPaint = function(ctx: PaintContext)
        ctx.fillStyle = "rgba(0, 0, 0, 0.65)"
        ctx:fillRect(8, 8, 236, 66)
        ctx.fillStyle = "#ffffff"
        ctx.font = "12px sans-serif"
        ctx:fillText("Kalphite Queen  role " .. my.role .. "  trip " .. my.trip, 16, 26)
        ctx:fillText(my.status, 16, 42)
        ctx:fillText("kills " .. my.kills .. "  policy " .. my.outcome, 16, 58)
    end,
    onStop = function(reason: string)
        api.log("Stopped:", reason, "kills", my.kills)
    end,
}
