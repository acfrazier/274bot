# Tuning scripts for `api.combat.neural`

> **Who this is for:** Luau script authors wrapping `api.combat.neural` around a
> boss fight, multi-bot raid or Wilderness encounter. For operator setup see
> [Fight with a neural policy](../manual/neural-combat.md); for the full call
> signature see [Luau API v2](../api/luau-api-v2.md).

`api.combat.neural` hands live combat ticks to a trained recurrent policy
(`RLG2`), while your script still owns staging, entry, looting, escape and
banking. Most live failures happen at the seams around the call rather than
inside the network.

## Minimal PvE starter

A short script that finds a nearby NPC and hands each fight to the bundled PvE
policy looks like this:

```luau
manifest {
    apiVersion = 2,
    name = "Lesser Demons PvE",
    version = "1",
    author = "Example author",
    description = "Fight nearby Lesser Demons with the bundled PvE policy.",
    category = "Combat",
    tags = { "pve", "neural-combat" },
    settings = {
        policy = { type = "string", default = "pve", label = "Policy" },
    },
    capabilities = {},
}

return {
    tick = function(api: Api)
        if not api.status.inGame() then return end
        local npcs = api.npcs({ name = "Lesser demon", radius = 15 })
        local target = nil
        for _, npc in ipairs(npcs) do
            if npc.maxHp == 0 or npc.hp > 0 then
                target = npc
                break
            end
        end
        if target == nil then
            api.wait()
            return
        end
        local res = api.combat.neural({
            policy = api.settings.str("policy", "pve"),
            stochastic = false,
            stopOnNpcDead = target.id,
            maxTicks = 180,
            fleeHpPct = 25,
            emergencyHp = 18,
        })
        if res.outcome == "flee" or res.outcome == "failed" then
            api.stop("Ended: " .. tostring(res.reason or res.error or res.outcome))
        end
        api.wait()
    end,
}
```

## Choose greedy or stochastic sampling

- **PvE bosses and raids:** set `stochastic = false` so the network takes its
  highest-scoring action on every tick. In Kalphite Queen testing, greedy
  sampling avoids random clicks onto nearby adds and keeps weapon swaps tight.
- **PvP and sparring:** keep `stochastic = true` (default `temperature = 1.0`,
  or `0.7` to tighten choices) so fights vary and opponents cannot predict one
  fixed loop.

## Stage inside visibility and clear adds

NPC visibility is 15 tiles. If a tunnel rope or ladder lands farther away
from a boss than that, walk into view before calling `api.npcs` and starting
`api.combat.neural`.

- Pick a staging tile close to the boss spawn and away from heavy adds.
- Turn on an entry protection prayer only after entering the room, not while
  waiting at gates or ladders.
- Ignore dead corpses (`npc.maxHp > 0 and npc.hp <= 0`) when checking whether a
  boss is up, and wait for the corpse to despawn after `"target_npc_dead"`
  before looting or counting kills.

## Multi-phase bosses and `maxTicks`

For a boss that transforms between NPC IDs, pass the **final phase** NPC type ID
in `stopOnNpcDead`. For the Kalphite Queen, pass `1160` (flying), not `1158`
(ground). The host waits until that ID is seen alive before treating `0` HP as a
kill, keeping one hidden state across the form change.

Size `maxTicks` for slow damage rolls or a teammate leaving early (`320` ticks
for a Kalphite Queen trip). The host clears any leftover script walk before the
policy steps, so a previous walk does not wake up after combat ends.

## Pair every ripcord with a fast escape

Ripcords (`fleeHpPct`, `fleeOutOfPrayer`, `emergencyHp`) stop the network and
return `outcome = "flee"` with `reason`. They do **not** teleport your account.
Never plan to walk out of a boss room after `out_of_food` or `emergency_hp`.

- **Best escape:** carry runes for a one-click spell teleport (for example
  Camelot on component `1174`). One-click spells have no chat choice for boss
  attacks to close.
- **Jewellery escape:** after rubbing a Ring of dueling, poll
  `api.dialog.answer(1)` across several ticks. This answers on the exact tick
  the choice opens after `p_delay(1)`.
- **Fallback exits:** retry rope, ladder and gate clicks four or five times. A
  combat hit or potion sip on one tick will not strand the account.
- **Prayer cleanup:** once safely outside the room, turn active protection
  prayers off before walking to a bank.

Keep two ripcord rules in mind when sizing supplies:

1. `fleeHpPct` and `emergencyHp` fire only when **zero edible food remains**, so
   the network can still combo-eat down to low Hitpoints while food lasts.
2. `fleeOutOfPrayer` counts Prayer potion doses only (not Super Restores) and
   fires when Prayer drops to `5` or lower with no doses left.

## Match the trained supply classes

The network reads backpack items by combat role: standard food, combo food
(such as cooked karambwan), Prayer potions, combat boosts, antipoisons, melee
and ranged weapons, ammunition and special-attack weapons. Verify every stat and
quest requirement for your gear before entering the room.

## Writing Wilderness PvP scripts (`policy = "pvp"`)

The bundled `pvp` policy expects hybrid Wilderness engagements (1v1 sparring,
2v2, or 4v4) and handles overhead prayer switching, weapon swaps, combo eating,
and special attacks inside `api.combat.neural`. Your Luau script owns banking,
Wilderness staging, squad readiness, and escape after a ripcord or round end.

Key PvP differences from PvE:

- **Sampling:** keep `stochastic = true` with `temperature` around `0.7`–`1.0`
  so fighters vary their switches and prayers instead of repeating one
  predictable pattern.
- **No `stopOnNpcDead`:** omit `stopOnNpcDead` and bound each round with
  `maxTicks` (e.g. `200`) plus `fleeHpPct`, `fleeOutOfPrayer`, and
  `emergencyHp`.
- **Friendly filtering:** `Play` builds a `FriendlySet` from your unlocked
  vault profiles (when **Treat vault profiles as friendly** is ticked), **Extra
  friendly players**, and your active `api.team` roster. To spar two of your
  own vault accounts 1v1, untick **Treat vault profiles as friendly** and leave
  `api.team` unjoined; for 2v2/4v4, call `api.team.join(roster)` so teammates
  are never targeted.
- **Wilderness walks:** pass `{ allow_wilderness = true, allowDangerZones = true }`
  to `api.walk.to` / `api.walk.near` when staging at your arena tile (e.g.
  Edgeville Wilderness `(3128, 3558, 0)`, level 4–5 and clear of NPC spawns).
- **Trained hybrid kit:** the bundled `pvp` model trained on a Level-81 Pure
  Hybrid kit. Carry Magic shortbow with Rune arrows, Dragon dagger, Rune
  scimitar, Staff of fire with combat runes, Sharks, Cooked karambwans, and
  Prayer potion(4). Matching those item classes gives the tightest switches.
- **Escape south of the ditch:** when `outcome == "flee"` returns, walk south
  of `z <= 3520` or cast a one-click teleport below level 20 Wilderness. Drop
  active overheads once in the safe zone before banking.

## Complete reference scripts

- **PvE 4-account boss team:** [`docs/examples/kalphite_queen.luau`](../examples/kalphite_queen.luau)
- **PvP Wilderness duel / squad:** [`docs/examples/wildy_pvp_duel.luau`](../examples/wildy_pvp_duel.luau)
