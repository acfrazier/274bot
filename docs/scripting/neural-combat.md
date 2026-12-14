# Tuning scripts for `api.combat.neural`

> **Who this is for:** Luau script authors wrapping `api.combat.neural` around a
> boss fight, multi-bot raid or Wilderness encounter. For operator setup see
> [Fight with a neural policy](../manual/neural-combat.md); for the full call
> signature see [Luau API v2](../api/luau-api-v2.md).

`api.combat.neural` hands live combat ticks to a trained recurrent policy
(`RLG2`), while your script still owns staging, entry, looting, escape and
banking. Most live failures happen at the seams around the call rather than
inside the network.

## Choose greedy or stochastic sampling

- **PvE bosses and raids:** set `stochastic = false` so the network takes its
  highest-scoring action on every tick. In Kalphite Queen testing, greedy
  sampling avoids random clicks onto nearby adds and keeps weapon swaps tight.
- **PvP and sparring:** keep `stochastic = true` (default `temperature = 1.0`,
  or `0.7` to tighten choices) so fights vary and opponents cannot predict one
  fixed loop.

## Stage inside visibility and clear adds

Client NPC visibility is 15 tiles. If a tunnel rope or ladder lands farther away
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
in `stopOnNpcDead` (for example `1160` for the flying Kalphite Queen, not `1158`
for the ground form). The host waits until that ID has been observed alive
before treating `0` HP as a kill, so the network keeps one recurrent hidden
state across the form change.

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
- **Jewellery escape:** if you rub a Ring of dueling or similar item, poll
  `api.dialog.answer(1)` across several ticks after the rub so you answer the
  exact tick the choice opens after the server's `p_delay(1)`.
- **Fallback exits:** retry rope, ladder and gate clicks in a short loop
  (`4`–`5` tries) so a combat hit or antipoison sip on the click tick does not
  strand the account.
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

See [`docs/examples/kalphite_queen.luau`](../examples/kalphite_queen.luau) for a
complete four-account reference implementation.
