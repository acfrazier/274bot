# RL Gym and pure-Rust policy inference

> **Developer reference.** This page is for people who train or run their own
> reinforcement-learning (RL) policies against 274bot. To use 274bot, start at the
> [README](../../README.md); to find another page, see the [docs index](../README.md).
> At the end you can build the Gym server, wire a trainer to it, export weights and
> watch two policies fight live.

274bot ships three RL pieces: a lockstep Gym server, an observation and action
contract, and a pure-Rust policy runner. The trainer itself is not in this
repository. You bring your own (PyTorch, JAX, anything that can speak JSON lines
and write a small binary file). Two trained `RLG3` policies also ship inside
builds with the `neural-combat` feature, which is on by default; see
[Bundled policies and neural combat](#bundled-policies-and-neural-combat).

## How the pieces fit

```
 lockstep Lost City 289 engine (Node child process, one tick per request)
        ^  LOCKSTEP_SOCK: JSON lines, exact wire-byte barrier
        |
 headless 274bot clients (1 to 4 fighters: "alice", "bob", "carol", "dave")
   encode Obs2196, compute the 51-bit mask, send the 5-head action
        ^
        |  Unix socket: reset / step / shutdown (JSON lines, base64 obs)
        |
 lockstep_gym_server example  <----->  your Python PPO / GRU trainer
                                            |
                                            |  writes .rlp / .rlg weights
                                            v
 MlpPolicy / GruPolicy (pure Rust, no allocation per tick)
        |
        v
 neural_wildy_duel example: two policies on an ordinary 600 ms server, live
```

- **Lockstep engine.** The engine does not run on a clock. It advances one game
  tick each time the Gym asks, so a rollout runs as fast as the CPU allows. The
  game is the real rev-289 engine, not a model of it.
- **Gym server.** The `lockstep_gym_server` example starts the engine for you,
  logs in one to four headless clients, and listens on a Unix socket. It accepts
  one trainer connection per run.
- **Trainer.** Your trainer sends actions, reads observations, masks, rewards and
  done flags, and updates the network.
- **Policy runner.** After training, you export the weights. `MlpPolicy` and
  `GruPolicy` load them and run the same network in Rust, with no Python and no
  allocation per tick.
- **Live duel.** `neural_wildy_duel` runs two exported policies against an ordinary
  600 ms server so you can watch them in the panel.

## Build

Both examples need the `live-harness` and `test-support` features:

```
cargo build --release -p host-play --example lockstep_gym_server \
  --features "live-harness test-support"
cargo build --release -p host-play --example neural_wildy_duel \
  --features "live-harness test-support"
```

Always use `--release` for rollouts and for timing. The Gym server needs a Unix
host and Node.js (`NODE_BIN` overrides the `node` command).

You also need a **lockstep-patched** Lost City 289 engine checkout. Apply the
bundled patch ([`tools/engine-patches/289/lockstep-289.patch`](../../tools/engine-patches/289/lockstep-289.patch))
to a clean Lost City rev-289 engine checkout with `git apply` so it listens on
`LOCKSTEP_SOCK`, exposes `resetArena` (including post-`update_all` varp writes
for autocast spells), and advances one tick per request. The Gym server refuses
to start if `src/app.ts` is missing from `--engine-dir`. For the cache and
navigation pack, see [Cache and local engine](cache-and-local-engine.md).

## Run the Gym server

```
target/release/examples/lockstep_gym_server \
  --engine-dir path/to/lockstep-engine-289 \
  --ipc-sock path/to/gym-0.sock \
  --work-dir path/to/gym-0-work \
  --game-port 47994 --web-port 1890 --mgmt-port 10890 \
  --slots 2
```

The server prints one JSON line when it is ready:

```
{"ready":true,"ipc_sock":"path/to/gym-0.sock","engine_pid":123,"server_pid":124,"slots":2,"ports":{...}}
```

Then connect to the socket. Each request and each reply is one line of JSON.

| Flag | Environment variable | Default | Meaning |
| --- | --- | --- | --- |
| `--engine-dir` | `LOCKSTEP_ENGINE_DIR` | required | Patched engine checkout. |
| `--work-dir` | `LOCKSTEP_WORK_DIR` | temp dir | Staged copy and logs. |
| `--ipc-sock` | `LOCKSTEP_IPC_SOCK` | temp file | Trainer socket path. |
| `--slots` | `LOCKSTEP_SLOTS` | `2` | `1` to `4` fighters (`alice`, `bob`, `carol`, `dave`). |
| `--game-port`, `--web-port`, `--mgmt-port` | `LOCKSTEP_*_PORT` | `47994`, `1890`, `10890` | Must be distinct and free. |
| `--npc-radius` | `LOCKSTEP_NPC_RADIUS` | `64` | Keep NPCs only inside this radius. |
| none | `BOT_NAV_PACK` | none | Navigation pack for the retreat step. |

The server stages its own copy of the game files, then rewrites the ports in that copy.
Your engine checkout is never touched, and you can run many servers side by side.

### The three requests

```
{"cmd":"reset","seed":7,"scenario":{"max_ticks":200,"escape_z":3520,"spec":{...}}}
{"cmd":"step","actions":[[3,0,1,0,2],[0,0,0,0,0]]}
{"cmd":"shutdown"}
```

- **`reset`** scrubs the arena and seeds the engine. `spec` is passed to the
  engine's reset. `max_ticks` defaults to `200`. `escape_z` switches on the
  single-agent escape task (below).
- **`step`** takes one action per slot. An action is five integers (the v3 heads).
  Four integers are read as the older v2 layout and converted.
- **`shutdown`** ends the run. The server stops the game process, then removes the socket.

Both `reset` and `step` reply with these fields:

- `obs`: one base64 string per slot, the 2,196 raw bytes of `Obs2196`.
- `mask`: one list of 51 booleans per slot.
- `rewards`, `terminated`, `truncated`: one value per slot (`step` only).
- `info`: ticks, outcome (`ongoing`, `died`, `escaped`, `terminated`,
  `truncated`), deduplicated `arena_npcs` (`{index, type_id, x, z, level, hp,
  max_hp, in_combat, size}`), and per-slot facts (`hp_eff`, `pray_eff`, `tile`,
  `died`, `weapon_id`, `overhead`, cooldowns and dispatch counts).

An error comes back as `{"ok":false,"error":"..."}` and the connection stays open.

With two slots the rewards are zero-sum (`r0 + r1 == 0`). The defaults are +1 for a
kill, +0.2 for remaining HP, +0.1 for remaining prayer, a 0.3 HP-difference term on
truncation, and a dense 0.4 damage-difference term each tick. With `escape_z` set,
slot 0 is the prey and gets a dense escape reward that shrinks as it nears the
Wilderness ditch.

### Vectorize: run several servers

One server drives one lockstep engine. To use
more cores, start 4 to 8 servers, each with its own `--ipc-sock`, `--work-dir`
and three ports. Connect one trainer worker to each. Across them you can reach
thousands of real engine ticks per second.

## Observation layout (`Obs2196`)

One observation is 2,196 bytes: **268 little-endian `f32`** followed by **281
little-endian `i32`** (`268*4 + 281*4`). `-0.0`, `NaN` and infinities are written
as `+0.0`.

| Block | Where | Size | Contents |
| --- | --- | --- | --- |
| Vitals | `f32[0..14]` | 14 | HP and Prayer (effective, base), Attack, Defence, Strength, Ranged, Magic (all `/99`); run energy; weight; run on; special energy `/1000`; special armed. |
| Wilderness and prayers | `f32[14..26]` | 12 | Wilderness level `/56`; distance from z 3520 `/64`; multi-combat; level above 20; above 30; skulled; protect-from-melee, missiles, magic active (`f32[20..23]`); Protect Item; two offensive-prayer tiers. |
| Cooldowns | `f32[26..32]` | 6 | Attack `/8`, eat `/3`, input lock `/3`, prayer `/3`, logout lock `/16`, fresh damage splat `/99`. |
| Worn and supplies | `f32[32..52]` | 20 | Weapon is melee, ranged or magic; weapon speed; range; special cost; attack style; shield. Food count, healing, Karambwan, prayer, boost and antipoison doses; escape teleport ready; glory ready; free slots; melee, ranged and special switch available. |
| Backpack | `f32[52..108]` | 28x2 | Per slot: magnitude (heal or doses) and usable now. |
| Nearby players | `f32[108..172]` | 4x16 | Nearest four. Per row: present, dx, dz, distance, HP ratio, in combat, targeting me, attackable, level difference, skull, overhead icons for three protection prayers, `weapon_style_scalar`, body armour tier, fresh splat. |
| Nearby NPCs | `f32[172..244]` | 6x12 | Boss/threat-sorted (`size >= 4` bosses first, then attackers targeting me, then footprint distance). Per row: present, dx, dz, distance, size, HP ratio, in combat, targeting me, attackable, melee/protection axis, ranged-or-magic/protection axis, splat or max hit. |
| Projectiles | `f32[244..268]` | 4x6 | Incoming first. Per row: present, source dx, dz, ticks to land `/150`, ranged, magic. |
| Item tokens | `i32[0..28]` | 28 | Item class per backpack slot (0 to 15, 0 is empty). |
| Item ids | `i32[28..56]` | 28 | Object id plus one per backpack slot. |
| Collision grid | `i32[56..281]` | 15x15 | Raw collision flags for `dz, dx` in `-7..=7`, row-major. Unloaded tiles are `0x0100_0000`. |

Distances and offsets are clamped to 15 tiles and divided by 15. Cooldowns are
tracked by the host, because the engine does not send them to the client.

`weapon_style_scalar` is `1/3` for melee or unarmed, `2/3` for ranged and `1`
for magic. A remote player's overhead icons come from the headicon bits the
server already sends, so a policy can react to the prayer its opponent is
wearing. For NPCs with an overhead protection `headicon`, columns `9..11` encode
style vulnerability and protection (`(1, -1)` for missiles+magic protection such
as Ground Kalphite Queen `1158`, `(-1, 1)` for melee protection such as Flying
Kalphite Queen `1160`, and `(1, -0.5)` for single ranged or magic protection);
all other NPCs encode their offensive style (`(1, 0)` melee, `(0, 1)` ranged or
magic, `(1, 1)` mixed).

### What the policy network sees

The policy builds a **605-value** input from the observation:

- all 268 `f32` values,
- each backpack item token looked up in a 16x4 embedding (28 x 4 = 112 values),
- the 225 grid cells as `1.0` (walkable) or `0.0`.

A cell is walkable when `flag & 0x0128_01FF == 0`. Unloaded tiles carry bit 24,
which is in that mask, so they count as blocked.

## Actions (v3)

An action is `MultiDiscrete([18, 5, 7, 5, 16])`: five heads, 51 mask bits in total.
Mask bits are laid out head after head, and index 0 of every head is "do nothing".

| Head | Mask bits | Values |
| --- | --- | --- |
| `move` | `0..18` | `0` hold; `1..=8` walk one tile (N, NE, E, SE, S, SW, W, NW); `9..=16` run two tiles in the same eight directions; `17` retreat toward the Wilderness ditch. |
| `consume` | `18..23` | `0` none; `1` eat food; `2` eat food plus combo food; `3` prayer potion; `4` cure or boost potion. |
| `pray` | `23..30` | `0` none; `1..=3` protect from melee, missiles, magic; `4` turn protection off; `5` Protect Item; `6` best offensive prayer. |
| `equip` | `30..35` | `0` keep; `1` melee weapon; `2` ranged weapon; `3` magic staff; `4` special weapon (prefers an affordable melee special weapon over a ranged bow, or re-arms an already-worn melee special weapon in place), then arm the special bar. |
| `combat` | `35..51` | `0` none; `1..=4` attack player by rank; `5..=10` attack NPC by rank; `11` best PvP combat spell; `12` best freeze spell; `13` escape teleport; `14` rub glory; `15` clean logout. |

- Rank is the row in the observation, so `combat = 1` attacks the nearest player.
- Spells are `OPPLAYERT` casts on the nearest player: Fire Wave or Flames of
  Zamorak for `11`, and Entangle, Snare or Bind (best first) for `12`.
- The mask is already legal-only: no food means no eat bit, a locked input clears
  most bits, and so on. Always mask the logits and sample per head.

### One tick, in order

The engine reads at most **5** user events per tick. The Gym sends them in this
order and stops when the budget is gone:

`equip -> pray -> consume -> combat -> move`

A combat action replaces the move, because a walk click cancels the attack. Every
tick also sends the keep-alive packet, so an all-zero action is a real tick.

### Masks for duels

In a 1v1 duel, NPC targets, escape teleports and logout are pointless.
`sanitize_pvp_duel_mask` clears mask bits `40..46` (attack NPC) and `48..51`
(teleport, glory, logout). It also clears a protection-prayer bit when that prayer
is already active, so the policy cannot spend a click on it. `sanitize_pker_mask`
is the smaller version: `40..46` and `50`.

Train with the same masks you will run with. A policy that learned with a mask
and runs without it will take actions it never saw.

### Version-3 observation (`ObsV3`, `--obs-version 3`)

`lockstep_gym_server` accepts `--obs-version 3` (default `2` for legacy trainers)
to emit `ObsV3`: **2,276 bytes** (`[f32; 288]` + `[i32; 281]`), appending 20
PvE + PvP scalars at `f32[268..288]` while leaving `f32[0..268]` bit-identical
to `Obs2196` (so `RLG2` checkpoints continue to slice `&f32[..268]` and `RLG2 -> RLG3`
warm-starts with zero-initialized columns `268..288` have zero tick-0 logit drift):

| Index | Feature |
| --- | --- |
| `268..272` | `hp_ratio`, `pray_ratio`, `missing_hp / 99`, `best_food_heal / max_hp` |
| `272` | `ticks_since_attack_cmd / 8` |
| `273..278` | Previous 5-head action (`move/17`, `consume/4`, `pray/6`, `equip/4`, `combat/15`) |
| `278` | `autocast_armed` (`varp[108] == 3`) |
| `279` | `ego_targeting_slot0` |
| `280` | `slot0_max_hit / max_hp` |
| `281..284` | Unconflated slot-0 threat flags: `melee`, `ranged`, `magic` (NPC attack kind/stats or PvP opponent weapon) |
| `284..286` | `self_frozen_rem / 24`, `slot0_frozen_rem / 24` (`Bind` 8 / `Snare` 16 / `Entangle` 24 ticks) |
| `286` | `slot0_overhead_matches_my_weapon` |
| `287` | `target_is_npc` (`1.0` PvE, `0.0` PvP) |

## Policy files

`RLP1`/`RLP2`/`RLG1`/`RLG2` start with a 12-byte header; `RLG3` (`ObsV3`, `625`-dim
trunk input) uses a 16-byte header, followed by raw little-endian `f32` values with
no padding and no names:

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 4 | Magic: `RLP2`, `RLP1`, `RLG3`, `RLG2` or `RLG1` |
| 4 | 4 | Version, `u32` = `1` |
| 8 | 4 | `hidden_dim`, `u32`, from 1 to 4096 |
| 12 | 4 | `RLG3` only: `obs_f32_len`, `u32` = `288` |

`RLP` is a feedforward actor-critic. `RLG` adds a GRU. `3` means 51 logits + `ObsV3`
(`288` floats, `625` trunk inputs, `701,556` params at `H = 256`); `2` means 51 logits
+ `Obs2196` (`605` trunk inputs, `696,436` params); `1` means the older 47-logit layout.
The loader checks the exact file size and rejects any `NaN` or infinite weight.

Tensors are written row-major in this order, exactly as PyTorch stores them
(`nn.Linear.weight` is `[out, in]`):

| Format | Order |
| --- | --- |
| `RLP` | Item embedding (16x4); actor trunk; critic trunk. A trunk is: `Linear(605,H)`, `LayerNorm(H)`, `Linear(H,H)`, `LayerNorm(H)`, `Linear(H,out)`. Each Linear is weight then bias, each LayerNorm is weight then bias. Critic `out` is 1. |
| `RLG` | Item embedding; encoder `Linear(605,H)` and `LayerNorm(H)`; GRU `weight_ih`, `weight_hh`, `bias_ih`, `bias_hh`; actor head; critic head. A head is: `Linear(H,H)`, `LayerNorm(H)`, `Linear(H,out)`. |

- Activation is `tanh` after every LayerNorm. The LayerNorm epsilon is `1e-5`.
- GRU gates are stacked in PyTorch order, `r`, `z`, `n`: rows `0..H`, `H..2H`, `2H..3H`.
  The update is `h = (1 - z) * n + z * h`, with `n = tanh(gi_n + r * gh_n)`.
- With `H = 256` and 51 logits, `RLP2` has 457,332 parameters and `RLG2` has 696,436.

A minimal exporter writes the header, then each tensor in order:

```python
import struct
import numpy as np

def write_policy(path, magic, hidden_dim, tensors):
    with open(path, "wb") as f:
        f.write(magic + struct.pack("<II", 1, hidden_dim))
        for t in tensors:
            f.write(np.ascontiguousarray(t.detach().cpu().numpy(), dtype="<f4").tobytes())
```

Pass the tensors in the order above. A wrong order still loads and gives wrong
actions, so check parity before you trust a file.

### Check parity and speed

Have your trainer dump a golden file from a short rollout: observations, masks and
the logits, value and argmax PyTorch produced. `RLG` files also need the hidden
state at each tick. Then run:

```
target/release/examples/neural_wildy_duel \
  --alice-policy path/to/policy.rlg --bob-policy path/to/policy.rlg \
  --verify-parity path/to/golden_gru_parity.json --bench-iters 2000
```

It does not connect to a server. It prints a JSON report and exits with an error
if any logit, value or hidden unit differs by `1e-5` or more. The report also
gives mean, median and 99th-percentile microseconds per tick for each fighter, and
the two-fighter total for one 600 ms tick. For `RLP`, use a golden file with
`vectors`; for `RLG`, one with `steps`, a `reset_h` flag per step and `h_out`.

## Watch two policies fight live

`neural_wildy_duel` logs in two accounts on a normal rev-289 server and runs one
policy per account in real time.

1. Start a rev-289 server where the two accounts may use debug commands. The
   runner uses them to set up gear and stats.
2. Run the duel:

   ```
   target/release/examples/neural_wildy_duel \
     --host 127.0.0.1 --port 43594 --web-port 80 \
     --alice-policy path/to/alice.rlg --bob-policy path/to/bob.rlp \
     --scenario deathmatch --rounds 5 --mode greedy --spectator-hint
   ```

   The runner prints each round, then a per-round result line with damage dealt,
   weapon and prayer switches, and microseconds per tick.
3. Open a panel on the same server, stand where the banner says, and use the
   `::` teleport line it prints. You see both fighters live.

| Flag | Default | Meaning |
| --- | --- | --- |
| `--alice-policy`, `--bob-policy` | required | `.rlp` or `.rlg` files. The format is read from the header. |
| `--scenario` | `escape` | `escape`: Alice flees a hybrid PKer across the ditch, 90 ticks. `deathmatch`: mirror hybrids, 150 ticks. |
| `--rounds`, `--loop` | `3`, off | Number of rounds, or run until you stop it. |
| `--mode` | `greedy` | `greedy` takes the best legal action; `stochastic` samples. |
| `--seed` | fixed | Seed for sampling. |
| `--corridor` | `A` | Escape start: `A`, `B`, `C` or `rotate`. |
| `--max-ticks` | by scenario | Round length. |
| `--alice-name`, `--bob-name` | `alice`, `bob` | Account names. |
| `--engine-dir`, `--nav-pack` | env `ENGINE_DIR`, `BOT_NAV_PACK` | Local engine and navigation pack. |

A fighter can use different architectures: Alice an `RLG` file and Bob an `RLP`
file is fine. The GRU state resets at the start of every round.

## Bundled policies and neural combat

A build with the `neural-combat` cargo feature (on by default in `host-play`,
`frontend-core`, `script-luau`, `panel` and `tui`, so default and release builds
include it; `--no-default-features` leaves it out) compiles two GRU
checkpoints into the binary from `crates/host/models/`: `pve_general_gru.rlg`
and `pvp_wildy_swarm_gru.rlg` (each `RLG3`, 2,806,240 bytes, `H = 256`,
701,556 parameters over 288-float `ObsV3`). No Python and no file path are
needed at run time.

| Key | File | Trained for |
| --- | --- | --- |
| blank, `pve`, `bundled:pve` | `pve_general_gru.rlg` | General & 10–99 HP low-level combat, Base-40 quest bosses (`RLG3` / `ObsV3`), the Kalphite Queen team, the King Black Dragon and all seven rev-289 random-event Guardians. |
| `pvp`, `bundled:pvp` | `pvp_wildy_swarm_gru.rlg` | 1v1 tribrid duels and 2v2 / 4v4 Wilderness swarms (`RLG3` / `ObsV3`). |

Keys are ASCII case-insensitive and ignore surrounding spaces. Any other text
is read as the path of an `RLG3`, `RLG2` or `RLG1` file. A cache shares one decoded
`GruPolicy` between all bots that use the same checkpoint (keyed by canonical
path metadata and the SHA-256 of the weights), so a four-bot raid holds one
2.7 MB weight buffer.

Three places choose a policy:

- **General Config → Combat → Combat engine → Neural policy** (the panel and the
  terminal app's Settings) saves `combat_engine` with a `neural_policy_path`.
  A blank path means `pve`. While it is selected, random-event Guardian fights
  and the Combat seat's fights against one attackable NPC ID (not PvP, not a
  named target, with no area, radius or spell options) run on the policy. A
  policy that cannot load returns the fight to the legacy machine. A ripcord
  hands a Guardian fight to the Guardian escape and ends a delegated NPC fight
  as aborted.
- Luau `api.combat.neural({ policy = "pve", ... })` runs one session and
  returns `{ outcome, ticks, reason?, error? }`. The built-in **Kalphite Queen
  team** card (`docs/examples/kalphite_queen.luau`) defaults its `policy_path`
  setting to `pve`.
- Rust callers use `Play::start_neural_combat_slot` with a `NeuralCombatConfig`.

The policy sees the same `Obs2196` observation and 51-bit mask as the Gym. The
host builds the mask from `FriendlySet` (your unlocked vault accounts, a
team's members and the extra friendly names), so a friendly player is never a
legal target.

`GruPolicy` is safe Rust with no `unsafe`, packs weights for vectorised
inference and allocates nothing in steady state. In lab runs in release
builds one bot costs about 26.9 µs a tick, a four-bot raid about 65.7 µs a
tick and a 100-bot swarm about 1.656 ms a tick, against the 600 ms game tick.

Three deterministic ripcords run in Rust before the policy acts each tick:

| Ripcord | Fires when |
| --- | --- |
| `OutOfFood` (`fleeHpPct`) | no edible food is left and Hitpoints are at or below the percentage. |
| `OutOfPrayer` (`fleeOutOfPrayer`) | no Prayer potion doses are left and Prayer is 5 or lower. Super Restore is not counted. |
| `EmergencyHp` (`emergencyHp`) | no edible food is left and Hitpoints are at or below the value. |

The session ends with `NeuralOutcome::Flee(reason)`. Luau `api.combat.neural`
sets each ripcord on its own, and an unset one is off. The Guardian and native
NPC delegations always leave `OutOfPrayer` off. Their Hitpoints ripcords scale
with maximum Hitpoints, so a low-level account with no food does not leave on
tick 0, and a native fight skips the percentage ripcord when maximum Hitpoints
is below 30 or the account starts at half Hitpoints or less.

### Bundled model lineage

Both bundled `RLG3` models descend from a single Wilderness escape prototype
and split into dedicated PvP and PvE branches after 1-tick NH tribrid
self-play:

```text
WildyEscape-v0 / v1 (RLP1 MLP) — fleeing a scripted PKer; closed the Lumbridge death-teleport loophole
  -> WildyEscape-v2 (RLP1 MLP) — multi-style overhead prayer switching (Melee / Ranged / Magic / Hybrid)
  -> WildyPvP-v1 (RLP1 MLP) — first 2-agent competitive self-play
  -> WildyPvP-v2 -> v2.1 (RLG1 GRU) — recurrent GRU + AlphaStar-style exploiter league
  -> WildyPvP-v3 (RLG2 GRU, 51 logits) — 2005 1-tick NH tribrid + 3-style exploiter league
       |
       +-> [PvP branch]
       |     WildySwarm-v1 (RLG2) — 2v2 multi-bot Wilderness swarm + FriendlySet + 1v1 retention (3.69M steps)
       |       -> WildySwarm-v3-S2 (RLG3 / ObsV3) — zero-init 605->625 warm-start, low-LR tight-clip PPO
       |       -> bundled pvp_wildy_swarm_gru.rlg — 0.50 linear model soup (75k + 150k checkpoints)
       |
       +-> [PvE branch]
             KalphiteQueen-v1 (RLG2) — 4-bot cooperative KQ raid
               -> PveGeneral-v1 (RLG2) — unified PvM + Random-Event Guardians + KQ + KBD
               -> PveBase40Quest-v2 (RLG2) — Base-40 rev-289 quest bosses + KQ / KBD / Guardian retention
               -> PveGeneral-v3-S2 (RLG3 / ObsV3) — scale-invariant ratios, 10-HP low-HP family, unconflated threats
               -> bundled pve_general_gru.rlg — + two weight-space circuits on reclaimed LayerNorm-balanced pairs:
                    Circuit #1 (enc[244,159] -> gru[40,144] -> actor[180,225]): overhead-active prayer-potion sip
                    Circuit #2 (enc[59,89]   -> gru[189,58] -> actor[21,2]):   unprotected scale-invariant low-HP eat
```

## Hard-won lessons

These come from training runs against this Gym. The Gym code enforces some of them
and the trainer must do the rest.

### Use the CPU for rollouts

These networks are small (about 456K to 700K parameters) and a rollout step has
batch size 1. Moving 2 KB to a GPU and back costs more than the matrix math. A
modern CPU, Apple Silicon included, beats MPS or CUDA here. Keep rollout inference
on the CPU and use the GPU only for the PPO update. Throughput then comes from
more servers, not a faster device.

### Latch death the moment HP reaches 0

Lost City queues a 10-tick death sequence, then teleports the player to Lumbridge.
Lumbridge sits near `z = 3218`, which looks like "south of the ditch" to a check
such as `z < 3520`. An escape task that only tests the tile will pay out for dying.

The Gym server therefore latches a death as soon as `hp_eff <= 0` and never lets a
latched slot count as escaped. It also counts a ditch crossing only for
`3490 <= z < escape_z`. If you write your own task or reward, do the same, and make
death terminal on the tick it happens.

### Remove pigeon superstition and redundant clicks

A policy will repeat any action that happened near a reward. Three habits help:

- **Two-sided threat.** Train against opponents that hit back in every style, so a
  prayer habit that only works against one style stops paying.
- **Small click penalty.** Charge a tiny cost for a prayer click that changes nothing.
- **Mask the pointless.** Mask a protection prayer that is already active and
  add a small bonus for keeping supplies, so food and potions are not wasted.

### Train against an exploiter league

If you train only against the latest copy of yourself, both sides drift into the
same blind spot. Keep a pool: old neural checkpoints plus scripted exploiters such
as a melee camper, a ranged camper and a hybrid "brid". The pool forces the policy
to answer attacks it would never invent itself.

### Rev-289 engine details

- **Potions delay input.** Drinking a potion calls `p_delay(1)`. A walk sent in the
  same tick is wiped. The mask clears move, equip and combat while the input lock
  runs, so never override it.
- **Dragon weapons need quest variables.** Set `zanaris` (varp 147) to `6` for
  Dragon dagger/longsword and `heroquest` (varp 188) to `15` for Dragon
  mace/battleaxe before you equip them mid-fight. The duel kits set `zanaris`.
- **Reset the freeze.** On tick 0 of every episode, set `frozen` (varp 42) to `-10`.
  That clears the 5-tick immunity window that follows a thaw, so Entangle can land
  from the first tick.
- **Special attack regenerates.** The special bar gains 10% every 50 ticks on its
  own. Do not read that as a bug in your observation.
- **Use real timing.** The Gym tracks eat, attack and input locks from the actions
  it sent. Do not add your own delay in the trainer.
