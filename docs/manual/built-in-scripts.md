# The built-in scripts

> **Who this is for:** you want to know what the Quester, Gatherer, Grinch and
> Sherlock do and which settings they have. When you finish, you can choose the
> right script and set it up. This page also explains the fighting that these
> scripts share, which 274bot calls Combat.

To start, pause and stop a script, see [Run scripts on your bots](running-scripts.md).
Look up a word in the [glossary](glossary.md).

## Which script do I need?

You pick these scripts in **Browse…**. Each has a category in the **Scripts**
window.

| Script | Category | Use it to |
| --- | --- | --- |
| **Quester** | Quests | Finish quests with step-by-step guides. |
| **Gatherer** | Gathering | Cut trees, mine rock or fish, and bank what you collect. |
| **Grinch** | Gathering | Pick up holiday items that lie on the ground near the start tile. |
| **Sherlock** | Treasure Trails | Solve clue scrolls. |

Combat is not in the list. You do not start it. See [Combat](#combat).

Builds with the `luau` and `neural-combat` features, which includes the default
and release builds, also list **Kalphite
Queen team**, a **Built in** Luau script. See
[Kalphite Queen team](#kalphite-queen-team).

The settings of each script are in **Script prefs**. The terminal app calls that
window **Parameters**. The setting names below are the names that the window
shows.

## Quester

The Quester follows one guide for each quest. A guide tells it where to walk, who
to talk to, what to fight and which items to take from the bank. The Quester
reads your quest list in the game to see how far each quest has gone.

274bot ships a guide for 67 of the 68 quests. 14 of them are qualified: they
passed live qualification, and the Quester runs them by default. The other
guides are drafts. See the
[known issues](https://github.com/acfrazier/274bot/issues?q=label%3Aknown-issue)
for the unsupported draft quests.

A saved draft choice shows why it cannot start and names the guide. To run draft
guides anyway, tick **Allow unqualified guides** in **Script prefs** with the
Quester picked. The setting is off by default. When it is on, the Quester panel
shows one warning that names the draft guides before you click **Start**.
The list also holds Haunted Mine. You cannot tick it because this server's
game content has no Haunted Mine quest.

## Quester: choose the quests

Open **Script prefs** with the Quester picked. The setting **Quests** shows a
checkbox for each quest.

- With no quest ticked, the Quester runs every qualified quest, in list order.
- With quests ticked, it runs only those qualified quests.
- **Order override** names quests to run first. **Skip** names quests to leave out.

To run one quest, tick it while the script is stopped, then click **Start**.
The Quester reads its settings at each start.

## Quester: settings

| Setting | Default | What it does |
| --- | --- | --- |
| **Quests** | none ticked | The quests to run. None ticked means all qualified quests. |
| **Allow unqualified guides** | off | Lets the Quester run draft guides: the quests you tick, the Order override, and every draft guide when no quest is ticked. Start shows one warning that names them. |
| **Order override** | none | Qualified quests that run first. A draft priority is refused unless **Allow unqualified guides** is on. |
| **Skip** | none | Qualified quests that do not run. |
| **Maximum deaths** | 2 | The Quester stops with a reason when the bot dies more often than this. The count covers all quests of one run. |
| **Partner account**, **Gang**, **Family Crest gauntlets** | empty, empty, `chaos` | Choices for two-account quests and for one enchantment. No qualified guide uses them. |
| **Allow teleports**, **Allow wilderness**, **Allow danger zones** | off | Walk permissions for this script. See [Run scripts on your bots](running-scripts.md#change-a-scripts-settings). |

## Quester: what it checks before a quest

Before it starts a quest, the Quester checks the quest list and the quest's
requirements: members world, skill levels, quests you must finish first, quest
points and items. A quest that fails a check is blocked, with the reason. For
example, `quest requires a members world` appears on a free world.

The Quester takes the items a quest needs from your bank. It learns what the bank
holds when the bank is open. A quest that has not started is blocked for a
missing item only after the bank has been open since you logged in.

## Quester: read a run

The **script** section shows rows such as `Quest` and `Queue`. `Quest` names the
quest that runs. `Queue` has one letter for each quest: `D` done, `R` running,
`Y` ready, `P` parked, `B` blocked or `?` not known yet. In the panel, the
**status** section shows what the bot does in its `phase` row. It reads
`walking`, `talking`, `fighting`, `banking`, `waiting` or `working`. The same
section also shows the current step comment.

A quest that fails is parked (`P`) with a reason, and the Quester goes on with the
next quest. Two stops need your action:

| Reason | What to do |
| --- | --- |
| `quest list was not observed within 30 seconds: log out and log in normally outside the tutorial (finish it if needed), then start the Quester again` | Do what the message says. |
| `cancelled by user input` | You moved the bot while the Quester walked or acted, so it stopped. Click **Start**; [Pause, resume and stop](running-scripts.md#pause-resume-and-stop) explains. |

The Log window shows the run in more detail. When a guide starts, the Log names
the guide, where it loaded from, a fingerprint of the exact file, and the first
step's comment. Stage changes, step starts, step skips and step finishes follow.

A skip line names the check that passed. Warnings name failed steps and the
reason a run parked. Repeated retries fold into one line with a count.

Each stage keeps its own step lines and the collect-step lines those steps
produce. The log of a long stage continues beyond its first few steps.

If a quest needs items first, the Quester collects them before the quest steps
begin. Those lines look the same as the lines of a collect step. A step start
line appears only when that step truly starts. Items that wait for a later stage
stay out until then. Cook's Assistant talks to the cook first and collects later.

## Quester: run guides from a folder

The Quester can also run quest guides from a folder on your computer. With the
Quester picked, **Script prefs** has a section **Quest Paths (all bots)**. Tick
**Load quest Paths from folder**, enter the folder and click **Reload Paths**.
The setting is off at first. The default folder is `~/.274bot/quester/paths/289`.
274bot does not create it for you.

The guides are for revision 289. New guides appear as drafts. In the terminal
app, press `o` on the Overview screen to find the load checkbox, the folder, and
**Reload Paths**.

Put each guide in `<folder>/<id>.json`. The `id` inside the file must match the
file name. An optional `index.json` lists guides in the order they appear:

```json
{"schema":1,"paths":[{"id":"cook","file":"cook.json"},{"id":"my-draft","file":"my-draft.json"}]}
```

A folder guide with the same name as a shipped guide replaces it. Other folder
guides join the list as drafts. Drafts from the index come first, then the rest
in file name order. The picker marks changed guides and drafts. When a guide
starts, the Log names where it loaded from.

Click **Reload Paths** to read the folder again without starting a quest. Each
start reads it too. To run an edit, stop the quest and start it again. A reload
never swaps a guide that already runs. Delete a changed file and reload to get
the shipped guide back. With the setting off, the folder is ignored.

Each file must fit in 1 MiB. The loader reads the first 256 files in file name
order and skips the rest. A bad file reports its name, its step, and the reason.
A bad changed file falls back to the shipped guide. A bad draft stays in the
list but cannot run.

The rest still load. Guides the server cannot run stay unavailable. Linked
files work if their target is a normal file. The report lists up to 31 problems.
When more remain, a last line reads `N more validation diagnostics omitted`. The
terminal app shows the short form only. Full details are in the Logs.

[Quest guides](../scripting/quest-guides.md#quest-guide-files) describes the file
format.
## Gatherer

The Gatherer cuts trees, mines rock or fishes. It needs the tool for the job:
an axe, a pickaxe, or the fishing tool and its bait. If the tool is missing, it
can take one from your bank.

Karambwan fishing uses a fixed delay, so the Knife technique does not apply.
A rune pickaxe mines every three ticks, so the Knife technique adds no speed.
The rs2b0t fly and iron re-click methods give no gain on revision 289.

## Gatherer: choose what to gather and where

| Setting | Default | What it does |
| --- | --- | --- |
| `skill` | Woodcutting | Woodcutting, Mining or Fishing. |
| `woodcuttingResources`, `miningResources`, `fishingMethod` | `normal`; `copper` and `tin`; `fishing.saltfish.op1` | What to gather. Only the setting for the chosen skill appears. |
| `targetPreference` | Best tier | **Best tier** or **Nearest**. It applies to Woodcutting and Mining. |
| `location` | Start | Where to work. See the list below. |
| `site` | none | The named place for `location` **Site**. |
| `customTile` | none | The tile for `location` **Custom**. |
| `radius` | 12 | How far from the work place to gather, from 2 to 64 tiles. |

The four places for `location`:

- **Start** works around the tile where the bot stands when you start the script.
- **Site** works at a named camp for the resource you chose.
- **Auto** searches outward from the start tile, up to 128 tiles.
- **Custom** works at a tile you enter.

## Gatherer: choose what to do with the haul

| Setting | Default | What it does |
| --- | --- | --- |
| `disposition` | Bank | **Bank** carries the haul to a bank and deposits it. **Power** drops it. |
| Bank: Nearest (default), or always use the bank you pick | Nearest | **Nearest** uses the nearest bank the bot can reach. A bank you pick is always used. |
| `baitTarget` | 100 | For Fishing: the bait to carry, from 1 to 10,000. |
| `food`, `foodTarget`, `eatBelow` | none, 0, 0 | The food to carry, how many, and the hit points at which to eat. 0 for `eatBelow` means half your maximum hit points. |
| `coinTarget` | 0 | The coins to top up to during a bank trip. A coin shortage never starts a trip. |
| `reserveTeleport`, `reserveCasts` | `Off`, 0 | A teleport spell and the casts to keep runes for. This does not allow teleports; `allowTeleports` does. |
| `deathPolicy`, `maxDeaths` | **Recover**, 2 | **Recover** walks back to the work place after a death. **Stop** ends the run, and so does the third death. |
| `allowTeleports`, `allowWilderness`, `allowDangerZones` | off | Walk permissions for this script. |

The Zanaris bank requires Lost City completion. The Mage Arena bank requires
wilderness permission.

A change of skill, resource or place applies at the next start. Other changes
apply to the running script at a safe moment.

When the Gatherer stops, the reason is on screen. Examples:

- `supply-missing:` and an item name: a tool, bait or food that you set is in
  neither the pack nor the bank.
- `inventory-blocked:` and a number: the pack is full and no product can be dropped.
- `Auto widening limit: tried: 4 (within 128 tiles)`: **Auto** found four used-up
  places.
- `died before a recovered haul completed` or `maximum deaths exceeded;
  Stop/Start required`: the bot died too often.

## Grinch

The Grinch picks up holiday items that lie on the ground near where you start
it, banks them and walks back. It works around one start tile. It never walks
beyond the radius to look for items.

| Setting | Default | What it does |
| --- | --- | --- |
| **Items** | all 18 | The items to pick up. Choose at least one. |
| `radius` | 12 | How far from the start tile to look, from 1 to 16 tiles. |
| **Bank: Nearest reachable, or the bank you pick** | Nearest reachable | The bank for the deposit. |
| `allow_wilderness`, `allow_danger_zones`, `allow_teleports` | off | Walk permissions for this script. |

The 18 items are:

- Easter egg, Disk of returning, Half full wine jug and Pumpkin
- The green, blue and red Halloween masks
- Santa hat and Christmas cracker
- The red, yellow, blue, green, purple and white partyhats
- Scythe, Bunny ears and Yo-yo

The Grinch banks only the items you chose. Other items stay in your pack. Its
status reads `waiting` when no chosen item is on the ground, and `working` while
it collects, banks or walks back. If the pack is full of other items, it stops
with `inventory is full and contains no selected item to deposit`. Saved changes
apply at the next start.

## Sherlock

Sherlock solves clue scrolls. Start it, and it waits until the bot holds a clue.
It then follows the clue: it walks to the place, searches or digs, fights the
wizard or key-keeper that a clue can bring, and opens the casket at the end.

Sherlock has no settings of its own. Its **Script prefs** window shows the three
walk permissions **Allow teleports**, **Allow wilderness** and **Allow danger
zones**, all off at first.

Sherlock has limits:

- It does not fetch a Spade. At a dig place without one, it waits.
- For some clues, it recognises the clue and then does nothing.
- If the bot dies, Sherlock ends that clue attempt.

## Kalphite Queen team

**Kalphite Queen team** is a built-in Luau script for four accounts. It sits in
**Browse…** as `[Luau] [Builtin]` and its details give the source as `Built in`,
so you do not load a file. The default and release builds have it. It needs the
`luau` and `neural-combat` features, so a build made without them does not list it.

The script fetches the kit, ropes the gates and brings the team home. Inside the
chamber, the neural combat policy fights.

Set **Team** to the four account names, separated by commas, and use the same
list on every account. The **Policy** setting (`policy_path`) starts as `pve`,
the bundled PvE model; `pvp` or the path of your own `.rlg` file also work.
Assign the script to the four bots, change its settings in **Script prefs** and
click **Start**, as for any other script.

## Combat

Combat is the fighting that other scripts use. It is not a script that you start,
so **Browse…** does not list it.

The Quester uses it for the fights in a quest. The panel shows `fighting` in the
`phase` row then. Sherlock uses it for the fights of a clue. A script that you
load can ask for a fight too.

Combat eats food, drinks potions and uses protection prayers during a fight.
The default and release builds have neural combat. There, **Combat engine** in
**General config** can hand fights to a trained policy; see
[Fight with a neural policy](neural-combat.md).

Combat keeps the prayers you turned on. It turns off only the prayers that it turned on.
A protection prayer that it turns on can switch off a different protection prayer
that you had on. It does not turn that one back on.

The bot keeps its poison reserve after a green hitsplat until it receives a
poison message, sees a poison tick or drinks a cure.
When poison is unclear, the bot assumes the strongest poison until a tick shows
its value, which can cause an early cure or pause.

When the game reports poison before its creatures update, the bot waits for that
update to identify which creature poisoned it. A cure needed at once is drunk at
once. A cure needed only for the worst case is drunk one game tick later.
During a bank transfer, a built-in script lets the transfer settle or time out
before it closes the bank and drinks a needed cure.

## Where to go next

| I want to… | Read |
| --- | --- |
| Start, pause and stop a script | [Run scripts on your bots](running-scripts.md) |
| Write a quest guide for the Quester | [Quest guides](../scripting/quest-guides.md) |
| See what does not work yet | [Known issues](https://github.com/acfrazier/274bot/issues?q=label%3Aknown-issue) |
