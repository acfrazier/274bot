# The built-in scripts

> **Who this is for:** what Quester, Gatherer, Grinch, Sherlock and
> Kalphite Queen team do, and their settings.

Start, pause, stop: [Run scripts](running-scripts.md). Words:
[glossary](glossary.md).

## Which script do I need?

Pick scripts in **Browse…**; each has a category in **Scripts**:

| Script | Category | Use it to |
| --- | --- | --- |
| **Quester** | Quests | Finish quests from guides. |
| **Gatherer** | Gathering | Cut, mine or fish; bank haul. |
| **Grinch** | Gathering | Pick up holiday items nearby. |
| **Sherlock** | Treasure Trails | Solve clue scrolls. |

Combat is not listed — you do not start it: [Combat](#combat).
`luau` + `neural-combat` builds (default, release) also list
**Kalphite Queen team**: [Kalphite Queen team](#kalphite-queen-team).

Settings: **Script prefs** (terminal app: **Parameters**).

## Quester

Quester follows one guide per quest — walk, talk, fight, bank items —
and reads your quest list for progress. All 69 revision-289 quests
ship, verified on a local engine, pickable in **Script prefs**.

## Quester: choose the quests

**Script prefs** → **Quest Queue**: tick quests to run in order.
Single quest: tick it while stopped, click **Start** (settings read
at each start).

## Quester: settings

| Setting | Default | Effect |
| --- | --- | --- |
| **Quest Queue** | none ticked | Quests in order; preflight first. |
| **Allow Wilderness** | off | Wilderness walks. |
| **Allow Teleports** | on | Teleport spells, jewellery. |
| **Allow Bank Fetch** | on | Fetch quest items from bank. |

## Quester: what it checks before a quest

Members world, skills, prerequisites, quest points, items. Failure
blocks the quest with a reason, e.g. `quest requires a members
world`. Bank items fetch only after the bank opened since login.

## Quester: read a run

**script** shows `Quest` and `Queue`, one letter per quest: `D`
done, `R` running, `Y` ready, `P` parked, `B` blocked, `?` unknown.
**status** `phase`: `walking`, `talking`, `fighting`, `banking`,
`waiting`, `working`, plus step comment.

A failed quest parks (`P`); Quester continues. Two stops need you:

| Reason | Action |
| --- | --- |
| `quest list was not observed within 30 seconds: log out and log in normally outside the tutorial (finish it if needed), then start the Quester again` | Do it. |
| `cancelled by user input` | You moved the bot. Click **Start**; see [Pause, resume and stop](running-scripts.md#pause-resume-and-stop). |

Log names each guide, source, fingerprint, first step comment, then
stage/step events; skips name the passed check, warnings name
failures. Retries fold into counted lines.

## Quester: run guides from a folder

**Script prefs** → **Quest Paths (all bots)**: tick **Load quest
Paths from folder**, enter the folder, click **Reload Paths**. Off
at first; default `~/.274bot/quester/paths/289` (not created).
Terminal app: `o` on Overview.

Guides are revision 289; new ones are drafts. Put each in
`<folder>/<id>.json`; `id` matches the file name. Optional
`index.json` sets order:

```json
{"schema":1,"paths":[{"id":"cook","file":"cook.json"},{"id":"my-draft","file":"my-draft.json"}]}
```

Same name as shipped replaces it; others are drafts. Index drafts
first, then file-name order. **Reload Paths** re-reads the folder,
as does each start. Stop/restart to run an edit; reload never swaps
a running guide. Delete a changed file and reload to restore shipped
guide. Off: folder ignored.

Files: max 1 MiB, first 256 by name. Bad file reports name, step,
reason; bad changed file falls back to shipped; bad draft stays
listed, cannot run. Linked files need a normal-file target. Report:
up to 31 problems, then `N more validation diagnostics omitted`.
Terminal app: short form; details in Logs. Format:
[Quest guides](../scripting/quest-guides.md#quest-guide-files).

## Gatherer

Cuts, mines or fishes, fetching a missing tool (axe, pickaxe,
fishing tool and bait) from the bank. Knife technique does not help
karambwan fishing or rune-pickaxe mining; rs2b0t fly and iron
re-click give no gain on revision 289.

## Gatherer: choose what to gather and where

| Setting | Default | Effect |
| --- | --- | --- |
| `skill` | Woodcutting | Woodcutting, Mining, Fishing. |
| `woodcuttingResources`, `miningResources`, `fishingMethod` | `normal`; `copper`, `tin`; `fishing.saltfish.op1` | What to gather. |
| `targetPreference` | Best tier | **Best tier** or **Nearest**. |
| `location` | Start | Where to work. |
| `site` | none | Place for **Site**. |
| `customTile` | none | Tile for **Custom**. |
| `radius` | 12 | Distance, 2–64 tiles. |

`location`: **Start** — start tile; **Site** — named camp; **Auto** —
outward to 128 tiles; **Custom** — your tile.

## Gatherer: choose what to do with the haul

| Setting | Default | Effect |
| --- | --- | --- |
| `disposition` | Bank | **Bank** deposits; **Power** drops. |
| Bank | Nearest | Nearest reachable, or your pick. |
| `baitTarget` | 100 | Bait, 1–10,000. |
| `food`, `foodTarget`, `eatBelow` | none, 0, 0 | Food, amount, eat-at HP; 0 = half max. |
| `coinTarget` | 0 | Coins to top up; shortage never starts a trip. |
| `reserveTeleport`, `reserveCasts` | `Off`, 0 | Spell, casts to keep runes for. |
| `deathPolicy`, `maxDeaths` | **Recover**, 2 | **Recover** returns; **Stop** ends; third death ends. |
| `allowTeleports`, `allowWilderness`, `allowDangerZones` | off | Walk permissions. |

Zanaris bank needs Lost City; Mage Arena needs wilderness permission.
Skill, resource or place changes apply at next start; others at a
safe moment. Stop reasons: `supply-missing:` + item (neither pack
nor bank); `inventory-blocked:` + number (pack full); `Auto widening
limit: tried: 4 (within 128 tiles)`; `died before a recovered haul
completed` or `maximum deaths exceeded; Stop/Start required`.

## Grinch

Grinch picks up chosen holiday items near the start tile, banks them
and walks back. Never beyond the radius.

| Setting | Default | Effect |
| --- | --- | --- |
| **Items** | all 18 | Items to pick up; at least one. |
| `radius` | 12 | Distance, 1–16 tiles. |
| **Bank** | Nearest reachable | Deposit bank. |
| `allow_wilderness`, `allow_danger_zones`, `allow_teleports` | off | Walk permissions. |

18 items: Easter egg, Disk of returning, Half full wine jug, Pumpkin;
green/blue/red Halloween masks; Santa hat, Christmas cracker; red,
yellow, blue, green, purple, white partyhats; Scythe, Bunny ears,
Yo-yo. Only chosen items are banked. Status: `waiting` (none on
ground), `working` (collecting, banking, walking back). Pack full
of other items: `inventory is full and contains no selected item to
deposit`. Saved changes apply at next start.

## Sherlock

Sherlock waits for a clue, then walks there, searches or digs,
fights the wizard or key-keeper a clue may bring, and opens the
casket. No settings of its own: only **Allow teleports**,
**Allow wilderness** and **Allow danger zones**, all off at first.
Limits: no Spade fetch (waits at a dig); some clues recognised then
ignored; death ends that attempt.

## Kalphite Queen team

Built-in Luau script for four accounts: **Browse…** as
`[Luau] [Builtin]`, source `Built in` — no file to load. Needs
`luau` and `neural-combat`. It fetches the kit, ropes the gates,
brings the team home; the neural combat policy fights inside.

**Team**: four account names, comma-separated, same list on every
account. **Policy** (`policy_path`): `pve` (bundled), `pvp`, or your
own `.rlg` path. Assign to the four bots, set in **Script prefs**,
click **Start**.

## Combat

Combat is the fighting other scripts use; you do not start it.
Quester (`fighting` in `phase`), Sherlock and loaded scripts use it.
It eats food, drinks potions, uses protection prayers. Neural combat
(default, release): **Combat engine** in **General config** can hand
fights to a trained policy — see [neural combat](neural-combat.md).

It keeps your prayers, turns off only its own. A protection prayer
it turns on may switch off another you had on; it does not restore
it. After a green hitsplat it keeps the poison reserve until a poison
message, tick or cure; unclear poison is assumed strongest until a
tick shows its value.

Poison reported before creatures update waits for that update.
Cure needed at once is drunk at once; worst-case only, one tick
later. During a bank transfer it lets the transfer settle or time
out first.

## Requirements

- Quester, Gatherer, Grinch and Sherlock: no extra features.
- Kalphite Queen team: `luau` and `neural-combat` features.
- Neural combat policy: `neural-combat` feature.

## Where to go next

| I want to… | Read |
| --- | --- |
| Start, pause and stop a script | [Run scripts on your bots](running-scripts.md) |
| Write a quest guide | [Quest guides](../scripting/quest-guides.md) |
| See what does not work yet | [Known issues](https://github.com/acfrazier/274bot/issues?q=label%3Aknown-issue) |
