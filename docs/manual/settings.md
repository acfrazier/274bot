# Change the settings

> **Who this is for:** you want to change how the app acts. When you finish,
> you can set the app options, the walking options and one script's
> settings. For accounts, see [Manage your accounts and log in](profiles-and-accounts.md).
> For running scripts, see [Run scripts on your bots](running-scripts.md).

## General config

The **General config** button sits under **WalkTo**. It holds the options
for the whole app, in four collapsible sections: **Global**, **Combat**,
**Render** and **Panel**.

### Global

**Server** names the server you bound when the app started. While a session
is bound, the row reads `revision fixed for this session`. Before a
session, **Revision before session** offers 274, 289 and 377. A change needs a
restart, and a flag on the command line still wins.

**Slot** names the focused bot, or `—` when none is focused.

**capture input** sends your mouse and keys to the focused game view. While
it is on, at most one keyboard feeds the game, and the frame rate does not
rise. While it is off, the game view only watches.

**session log file** writes the session's log under `~/.274bot/logs/`. The
files rotate, and the option starts off. While it is on, the row reads
`writing <path>`.

### Combat

**Start fights with players** is off by default. Bots always fight back when a
player attacks them. **Combat engine** picks the **Legacy state machine** or
**Neural policy (RLG2)**; see [Fight with a neural policy](neural-combat.md).

### Render

**Viewport residency** picks which bots keep a 3D world in memory: **Active
only** (the default), **Pinned** or **Headless**.

**focused 50 fps** paints the focused bot at 50 frames per second. **other slots
50 fps** paints unfocused MultiBox rail and Grid bots at 50 frames per second.
**only render focused** paints only the focused bot. **full rate (this run)**
appears during a live run and paints every drawing slot; it is never saved.

### Panel

The **Panel** section ticks which strip sections stay visible and sets the
panel colours.

## Render and memory mode

The render row offers **none**, **GPU** and **CPU**. The
**lowmem**/**highmem** button queues the memory mode for the next login
after a clean logout. Textures, tabs and sound stay unchanged until then.

## Nav config

The **Nav config** button opens the walking options.

The **Routing** group holds the walk permissions: **allow teleports**,
**allow wilderness** and **allow bank fetch**. Bank fetch applies to manual
**WalkTo** only. The settings are global except where stated.
rs2b0t-compatible scripts always allow wilderness and bank fetch.

The group also holds the prerequisite grants: **Allow dialogue steps on
walks** and **Allow starting quests on walks**. Both default on, including on
a first run; an unreadable or malformed settings file denies them until the
next save. The grants are additive: the global switch or the script's own
grant allows the step, and only a per-request Forbid narrows it.

Danger routing has two levels. **Always** is the default and lets every walk
cross dangerous monsters without a survival check. Choose **Never** when a
low-level bot should avoid aggressive monsters near the King Scorpion zones by
Falador East. A script can still request a crossing. With Never, the request
passes only when the chance of death is at most 1%.

An older saved pair of `allow_danger_zones=false` and
`survivable_routing=true` now loads as **Never**. The legacy second bit no
longer selects another level; if both danger bits are true, **Always** wins.

**Always** lets every walk cross without the survival check. The window warns
`Global danger-zone override is enabled.`

**Pause script on manual movement** pauses any running script when you move the
bot yourself. It starts on. When off, your clicks go straight to the game
without pausing scripts. See
[Pause, resume and stop](running-scripts.md#pause-resume-and-stop).

The **Display** group holds **show nav path**. The **WalkTo map** group
holds **ask before baking terrain**. Unticked, the map bakes without
asking.

## Script prefs

The **Script prefs** button opens the settings of the picked script. Each
profile keeps its own settings. A tick box or a choice saves at once. A
text or number field saves when you press Enter or leave the field.

Edits you have not saved block **Start**. The window says
`Unsaved settings prevent Start. In Script prefs, press Enter to save a field or press Escape to discard it.`
Hidden edits are named with **Discard unsaved settings**.

Some settings apply at once. Others apply at the next start. The window
then says `Restart required to apply saved settings.` A number field shows
its valid range, and a bad value shows an error before the form closes. A
script with no settings shows `(no parameters)`, and its button stays
dimmed. For the full rules, see
[Change a script's settings](running-scripts.md#change-a-scripts-settings).

## Random events and loadouts

Random-event handling is a profile option, not an app option. Set
**random events** and **Policies** in the **Profiles** window, as
[Manage your accounts and log in](profiles-and-accounts.md#add-change-or-remove-a-profile)
describes.

The guardian matches dialog and strange-plant NPC names, and hazard loc names,
without regard to letter case.

The **Loadouts** button opens the window of saved gear lists, which all
profiles share.

## In the terminal app

The terminal app has no config windows. Press `o` on the Overview screen to
open its settings.
