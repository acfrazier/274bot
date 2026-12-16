# Fight with a neural policy

> **Who this is for:** you want your bots to fight with a trained neural policy
> instead of the built-in combat machine. When you finish, you can pick a
> bundled policy or your own, and you know when a fight leaves it.

A neural policy is a small trained network that picks each combat action. 274bot
ships two, inside the program. They need no Python and no file.

| Policy | What it plays |
| --- | --- |
| **PvE** (`pve`) | Quest bosses, the Kalphite Queen, the King Black Dragon and the random-event Guardians. |
| **PvP** (`pvp`) | One-on-one duels and two-on-two or four-on-four Wilderness fights. |

The policies are in the default and release builds (the `neural-combat` cargo
feature, on by default). **Combat engine** still starts on **Legacy** in 0.3.2;
you switch it to **Neural policy** yourself. To build without the policies and
their 5.5 MB of weights, turn the default features off and add the ones you want:

```bash
cargo build --release -p panel --bin panel-play --no-default-features --features js,luau
```

## Turn it on

1. Open **General config**, then the **Combat** section.
2. Pick **Neural policy (RLG2)** in the **Combat engine** drop-down.
   The **Policy** field appears.
3. Leave **Policy** blank to run the PvE policy, or click **Bundled PvE** or
   **Bundled PvP**. To run your own policy, type the path of its `.rlg` file.
4. Press Enter, or click outside the field, to save it.

Pick **Legacy state machine** to go back. The terminal app's settings have the
same **Combat engine** and **Policy** rows. Press `e` there to edit the path.

A build made without the feature shows `This build has no neural combat. Rebuild
with --features neural-combat to select it.` and reads a saved neural choice as
**Legacy**.

## What the policy fights

With the neural engine picked, the policy plays random-event Guardian fights
automatically and plays the fights that scripts ask for against one attackable
NPC, named by its single NPC ID. Turning the engine on alone does not attack
ordinary monsters without a script running. It does not play fights against
players that a script starts, fights against NPCs named by name, or fights with
an area, radius or spell option. Those use the legacy machine.

The Luau script **Kalphite Queen team** fights through the PvE policy. See
[Kalphite Queen team](built-in-scripts.md#kalphite-queen-team). For a Wilderness
PvP script built on the bundled `pvp` policy, see
[`docs/examples/wildy_pvp_duel.luau`](../examples/wildy_pvp_duel.luau). For
script authors calling `api.combat.neural`, see
[Tuning scripts for `api.combat.neural`](../scripting/neural-combat.md).

## Running PvP fights with the bundled `pvp` policy

The bundled `pvp` policy is trained for hybrid Wilderness combat (overhead
prayer reads, melee/ranged/magic weapon switches, combo eating, and special
attacks) in 1v1 duels and 2v2 / 4v4 squad fights.

Because the global **Combat engine** setting only delegates Guardian and
single-NPC fights, PvP fights run from a Luau script calling
`api.combat.neural({ policy = "pvp", ... })` (for example
[`wildy_pvp_duel.luau`](../examples/wildy_pvp_duel.luau)):

1. **1v1 sparring between your own accounts:** open **General config → Combat**
   and untick **Treat vault profiles as friendly**. Leave **Team** blank so
   each account sees the other as an enemy.
2. **2v2 or 4v4 team fights:** keep **Treat vault profiles as friendly** on (or
   list your squad in the script's **Team** setting). Team members are
   protected automatically, while non-allied players remain valid targets.
3. **Allow Wilderness walks:** scripts walking into the Wilderness pass
   `allow_wilderness = true` in `WalkOptions` (and operators can leave global
   Wilderness routing off for non-PvP scripts).

## Friendly players

**Treat vault profiles as friendly** (on by default) keeps the policy away from
your unlocked accounts. Untick it to let your own accounts spar. **Extra
friendly players** adds names to protect. The members of a Luau team are
friendly too. The policy never acts on a friendly player.

## When it leaves a fight

Before each action, 274bot checks up to three exits and ends the fight when one
fires:

- You have no food and your Hitpoints are at or below a set percentage.
- You have no Prayer potion and your Prayer is 5 or lower.
- You have no food and your Hitpoints are at or below a set value.

A Luau script that calls `api.combat.neural` chooses which of the three are on.
Guardian fights and fights delegated from the engine setting never use the
Prayer exit. The Hitpoints exits there scale with your maximum Hitpoints, and a
fight against an NPC leaves them off when your maximum is too low.

When an exit fires in a Guardian fight, the Guardian's escape takes over. When
it fires in a delegated NPC fight, the fight ends as aborted and does not
resume on the legacy machine. When the policy file cannot be read, the fight
goes to the legacy machine.
