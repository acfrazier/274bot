# Scripts (`crates/script`, `crates/script-js`)

Script **kernel** (Core, `crates/script`) plus the **JS runtime** (`crates/script-js`)
for the bot host. Compiled cards are rust-first on 274bot
`api`. Catalog and external TypeScript/JavaScript bots load through a thin
compatibility shim in `script-js`; **behavior, configuration, and fail-closed helpers are
owned in Rust**. The shim does coercion and marshaling only. The only
JS ↔ Rust isolate wire is **FlatBuffers** (codec in `script-js` as
`src/wire/isolate_fb.rs`, schema at `crates/script-js/schema/isolate.fbs`) — there is no extra JSON host wire
and no foreign JS policy runtime in-tree.

WalkTo is **host nav** (panel picker / TUI map), not a script card.
`native::Script::on_random` is a rising-edge knock (`RandomClaim::Host` default).
While the host guardian holds a trapped random (Maze, Mime, Strange box) the
native run is frozen. The guardian gives one Maze visit 1,000 game ticks (twice
the content's 500-tick reward clock); after that, and for the Maze or Mime
square with random events off, the square is inert and any unheld running
script (native or Load) standing on it fails with `random-trapped` and takes
the terminal Blocked Stop described below instead of continuing there.
With random-event handling off, detected events do not freeze scripts through
either the Guardian hold or the pending-event ownership flag. This includes
held Strange boxes. Detection still publishes the event's kind and name.
Catalog cards come from an external `$RS2B0T` / `--catalog` checkout
(upstream `rs2b2t/rs2b0t` layout: `src/bot/scripts`), not a copy in this
tree. `$RS2B0T` wins over the persisted root (`~/.274bot/rs2b0t-path`,
written on the first successful catalog parse). Scripts run on whatever
world the bound **server profile** logged into (see [server-profiles.md](../reference/server-profiles.md)).

Compatibility is **partial**. Unsupported helpers and options fail
explicitly. Do not treat runner PASS, a single live gold, or a historical
inventory count as “all catalog scripts / all options qualified.”

Members that still stop a script with `not impl` include `Game.castOnNpc`,
`Shop.buyById`, `ChatDialog.makeOne`, `Quests.journal`, `Traversal.remaining`
and `requestRepath`, `EntityQuery.inside` and `nearestPreferLocal`, script
events (`events.on`/`off`, `registerScript`), the task-tree classes
(`AcquireTask`, `BranchTask`, `LeafTask`) and several
gathering, fishing and banking data helpers. The generated
`crates/script-js/src/shim/declared_surface.js` and
`crates/script-js/compat-js/overlay-not-impl.json` list the unconditional ones. A
helper that refuses one request at run time (for example `Traversal.walkTo`
given `pathFollow`) raises the same `not impl` error with the reason.
For example, `walkOpening` refuses a positive `doorStepTicks` value because the
native traveller cannot delay the step after it observes the open door.

## Build modes

The operator apps enable `js` by default. A product built with
`--no-default-features` keeps the native Gatherer, Grinch and Quester, but
does not include the JS runtime or offer Load, Reload, catalog or rs2b0t
profile-import controls. Native settings, lifecycle and paint controls remain.
See [building without JavaScript](../dev/build-from-source.md#builds-with-and-without-javascript-and-luau)
for the separate application build commands.

Saved File and catalog selections use the same Core vocabulary in both
builds. In a build without JS, Start returns the typed
`SurfaceError::NoFactory(SurfaceKind::Js)` refusal. The saved identity is
not rejected as malformed or replaced with another card.

## Luau scripts (experimental)

`script-luau` is a second, experimental script runtime. A `.luau` file starts
with a literal `manifest { ... }` statement that the host reads without a VM,
and returns a table with `tick`, and optionally `onPaint` and `onStop`. The
operator apps load it only after the operator turns on **Use experimental Luau
script runtime** in Settings. It runs in a sandbox with no file, process or
network access, under a memory cap and a CPU watchdog. See
[writing-luau-scripts.md](writing-luau-scripts.md) for the authoring guide and
[luau-api-v2.md](luau-api-v2.md) for the API reference.

## Native contract boundary

Compiled cards and the slot use `script::native::Script` exclusively. Each
`CompiledCard` descriptor owns its static metadata, versioned `SettingDef`
schema, per-account bulk-copy exclusions, typed preparer and Rust factory.
Browse, scenario Starts and Start handles all use that registry; there is no
second parameter-default table or crate-root `Script` trait.
The descriptor also defines its native request kind and optional lifecycle hooks.

The built-in Core registry contains Gatherer, Grinch and Quester. Hosts install Sherlock
with `script_js::install_cards()` before reading the
registry. Sherlock is available only in builds with the JS runtime. Sherlock was meant
to be native. In practice it became a port of the compatibility clue machine, so it needs
the JS runtime build until the native clue rewrite replaces that machine. Sherlock itself
never creates a V8 isolate. Reinstalling that canonical slice is idempotent. Duplicate card IDs
reject the complete new slice. Each slot refreshes its cached slice on the first
frame after a publication.

Start prepares settings and selected resources on a `FamilyPreparation`
worker, then installs only if the captured slot/control generation is current.
Assignment changes after Ready, never on enqueue. Stop, replacement and
profile removal invalidate late replies. Invalid settings or factory failure
retain the previous assignment and report a structured rejection.

Preparation callbacks share one WorkAdmission background worker. Pass the
existing `FamilyPreparation` capability to nested family decoders. Profile
preparation uses `TemplatePreparation::step_on_worker` for this reason.
Do not submit another background job and wait for it from that worker.
`WorkService::wait_terminal` returns `WorkWaitError::WouldDeadlock` for a
pending job on the caller's own background worker. `PreparedTask::join`
preserves that typed error and abandons the unconsumed job. An already
published terminal remains consumable without waiting. This refusal does
not mark the service unavailable.

G2b's WorkAdmission detector warns once when an active step has not returned
for 60 seconds. Elapsed time alone does not make the service unavailable.
A worker that never returns publishes `ProgressLost` only when the bounded
shutdown wait expires, not while the application continues to run. Worker
start failure and an uncontained worker panic still publish an immediate
permanent condition. A late return never clears a published condition, and
resource custody stays charged until actual return and terminal consumption.

The slow-step warning is log-only. There is no persistent operator health
banner for a worker that never returns; session file logging is optional.
`WorkService::wait_terminal` and `PreparedTask::join` have no overall timeout
for a pending preparation. Frontend callers check completion before joining,
but a hung preparation can remain pending until process exit.

`NativeTick` borrows the frame/evidence/pin/recovery views and the shared
status/paint/log output. Native instances allocate no isolate. Status and paint
are shared on change; focused detail retains rich status while fleet rows remain
scalar. A slot that has never attempted a native Start allocates no native
instance, preparation or retained cell; a rejected Start may retain its cell.

### Frozen refactor seam (F0)

`api::script_contract` defines neutral request stamps, lineage and captured
authority, outcomes over the shared `Settlement`, prompt/result page values,
and the bounded seat vocabulary. These are definitions, not an activated seat.
`script::native::request` keeps typed native argument ownership and family
pause, takeover and reconnect policy. Native code does not require a JS value.

`native::ScriptServices` borrows the existing `NativeActions` and `ActionContext`.
It rechecks the shared execution fence and session gate before action admission.
T1.3 installs this capability in owner-controlled tick contexts. Family cutovers
bind their real native arguments first. The JS adapter remains optional.
The `native::abi` member table records current callback path/value behavior.
`native::custody` defines sticky acknowledgements, prompt/event deduplication,
and terminal-receipt retirement without retaining a JS Promise itself.

The dev-only `seat-model` oracle checks these definitions. Its chosen rules
require at most 16 live entries, four future root positions, and 32 shared
live/retained-result credits. Controls and releases reserve 115 encoder rows.
Gameplay uses at most 141 rows and cannot displace that reservation.
Guardian actions remain outside lineage and foreground filtering.
Gather, Combat and progress own the foreground. Hunt does not.

`native::divergence::DIVERGENCES` records every approved Q5 row and the open
row 8a. Hunt activation waits for T2/T1 to extend and review its model rule.
F0 changes neither current dispatch nor the isolate schema. T1.3 and I-family
activation retain the real lifecycle, promise, encoder and family proof duties.
Core `script` carries no JS dependencies (`deno_ast`, the V8 and isolate crates and the
FlatBuffer wire live in `script-js`).

Rust callers use Core types through `script::interact`, `script::paint`,
`script::card`, `script::native::seat_rows`, and
`script::native::snapshot_source`. `script_js::wire` owns the JS isolate
codec; it does not re-export Core interaction, paint, card, or snapshot types.

A native `ScriptFlow::Blocked` is terminal. So is a published
`NativePhase::Blocked` carrying a failure, even if the tick returns `Continue`.
Quester, Gatherer and Sherlock take the same slot-level Stop path as operator
Stop: cancel actions and walks, release quiet leases, and discharge an owned
WalkGuard's owed off-click. For each `Failed`, `Stopped`, or `Completed`
lifecycle receipt, host observation resets the navigation session exactly
once, including routes, route inspect, bank picks, carried walks, and duel
offers. A blocked instance is dropped and the slot is Idle, not Running. Its
terminal blocked status and reason remain available to panel and TUI through
frontend-core, which label the stopped slot `stopped (blocked)`, and to the
change-only status log. They carry no run/control
authority. Watchdog, reconnect and fleet polling cannot restart that run; the
operator must explicitly Start again.
`Waiting` remains live until the card's own bound produces a terminal failure.

Native cards can return `Script::waits_for_evidence()` after foreground work
retires. The slot suspends gameplay-idle recovery and wedge accounting, not
scheduler-stall checks, missing-packet warnings or session handling.
This is not a frozen or Blocked state. The card clears its wait before
evaluation and on Pause, hold, Stop, death or invalid scene/session evidence.
`NativeTick::note_progress()` records confirmed content progress for the current
run/session. The slot consumes it once through the existing watchdog path.
It emits no packet and spends no interaction budget. Clicks and idle ticks
are not progress.

The typed action-machine facility drives real machines: `NativeActions::begin`
and `poll` admit and advance each family's operations. Ordinary admission allows
one interaction event per observed tick. Disposal may admit up to five interaction
events per observed tick; batch admission consumes all five. Action transitions
are capped at 32 per tick.
A native or compiled machine can be polled again when evidence changes within
the same observed tick; those polls consume new receipts and facts but do not
advance tick windows or refresh either allowance.
Tick-based quiet, stall and settle counters must distinguish observed ticks
from polls. Poll-time admissions wrapped in
`defer_budget` defer `ActionError::BudgetExhausted` to a later tick without
counting a failed attempt, and callers commit request state only after admission.
Not every begin is wrapped: a non-emitting begin can still exhaust the
transition allowance unless its caller handles that error. Root Quester begin
handles `BudgetExhausted` without counting an attempt. Dialogue gap rearms also
spend their finite allowance at most once per observed tick, not once per drain.
`ActionError::Unavailable` is a per-request refusal (for example a disposal
that requires a slot-exact Drop). Sherlock retains its existing clue
queue/dispatch behavior through one crate-private borrowed host frame (no raw
driver). Sherlock lives in `script-js` and is available only in builds with the JS
runtime. Sherlock was meant to be native. In practice it became a port of the
compatibility clue machine, so it needs the JS runtime build until the native clue
rewrite replaces that machine. Sherlock itself never creates a V8 isolate.

Compat machines opt in to evidence-only snapshot passes individually. The bank
open and select families, `Bank.close`, `withdrawLoad`, the single-transfer bank
ops (`Bank.deposit`, `withdraw`, `withdrawById`, `withdrawX`, `withdrawXById`)
and the `Shop` calls do, so they finish on the snapshot that confirms them
instead of the next game tick; the deposit loops, `withdrawTo` and note-mode
still advance on game ticks. The dedupe key tracks changed snapshot evidence,
not the native input lease's lifecycle identity. A later dirty drain in the
same tick can therefore settle a bank/shop acknowledgement, while unchanged
evidence gets no duplicate pass.
These passes do not call `on_game_tick`, run `loop`, advance `delayTicks`, or
replenish callback/action budgets.

Host bank-selection ranking uses a five-second wall-time deadline. Per-frame
polling can expire that ranking window without another PLAYER_INFO; repeated
polls do not shorten it. Its air-order fallback is a candidate, not proof that
movement or arrival succeeded.

A followed-walk completion can be re-observed on the PLAYER_INFO frame before
all of that tick's zone packets have drained. Its receipt is not a tick-end
or a complete scene-update fence. A consumer that starts another interaction
on that receipt must revalidate the selected scene identity and live reach
against the evidence available at dispatch; PLAYER_INFO alone does not prove
that a stale location still exists.

Selected fact strings can be shared with a decode-local `api::selected::FactStrings`;
drop the interner after preparation and let the family-held Arcs own their
lifetimes. `FactKey::new` has no global intern pool. `RunKey.slot` comes from
Play's worker lifetime owner, not a second allocator. Evidence freshness
compares `(tick, sequence)` lexicographically within that exact run/session.
Authorize quest gates through `QuestCatalog::test_gate`, not raw numeric
signal ranges. Fact-record optional fields require explicit `null` when no
value applies; omission is not proof of no requirement.

## Two runners

| | Compiled (Browse our cards) | Load / catalog (operator file or `$RS2B0T`) |
| --- | --- | --- |
| When V8 exists | Never | JS/TS Start or isolated catalog validation only |
| Wake | PLAYER_INFO advances the observed tick; changed evidence can re-poll machines at the same tick | same, with eligible compat rows/condition waits pumped without another JS game tick |
| House API | Rust `tick(&mut NativeTick) -> Result<ScriptFlow, ScriptFailure>` | `export const manifest` plus `export function tick` (JS API v2, [writing-scripts.md](writing-scripts.md), [js-api-v2.md](js-api-v2.md)) **or** an rs2b0t `defineBot`/`default-export class` |

Idle = no isolate. Stop tears down V8. Pause / not `is_up` keeps the
instance; `want_run` distinguishes operator Pause from offline.

The process root calls `script_js::bootstrap_v8_platform()` on its main thread
before creating any V8-using worker. A worker cannot bootstrap the protected
platform after that point. One Tokio runtime bridges the per-bot isolate
threads; one supervisor owns execution/hook deadlines and physical retirement.
Dropping a Load handle does not release its process isolate reservation until
the V8 thread exits. A bounded quarantine retains over-deadline threads; when
all four credits are occupied, new JS is refused instead of silently detaching
another worker. `script_js::isolate_capacity_status()` reports active
isolate reservations, unjoined retiring gameplay and validation rows, credited
quarantine (including validators), and uncredited raw-drop rows. Retiring rows
remain charged to their original admission until joined or credited transfer;
a quarantined validator retains its validation seat until actual join. The
retirement log line `JS isolate quarantined after join deadline` means physical
join did not occur by the setup (10 s when still starting) plus join (2 s)
allowance, not that the isolate or permit has been freed. It is not a process
shutdown; at saturation the JS Start/restart/validation refusal remains visible.
The supervisor processes retirement outside its process registry lock and
recovers poisoned isolate-local locks during cleanup: a failed isolate cannot
poison the process registry or stop admissions for unrelated accounts.
If the independent execution deadline supervisor is stopped or at capacity,
the current execution is cut immediately and its tick error names the actual
cause rather than labelling healthy work runaway. Pause normally allows
already-entered healthy work to finish, except when no independent deadline
could be registered; an unbounded execution is never allowed to continue.
Catalog refresh validation uses one serialized process seat with a bounded
16-job queue (at most 256 cards / 16 MiB per batch). The product entry point
is `script_js::LoadIsolate::validate_prepared_batch`, which returns an owning
`ValidationBatch` receipt. When that queue is full, the refresh owner retains
its one pending batch on the receipt and retries non-blockingly on later
polls (`ValidationBatch::try_recv`) instead of failing Reload; dropping the
receipt cancels a held pending batch or skips an already-queued one. The
current generation alone can apply the returned prepared cards.
The former synchronous `validate_source`/`PreparedCard::validate` one-off
helpers and their `Single` queue job are removed; tests and product use the
same bounded batch/receipt path, so no one-off queue-full refusal remains.

A Load slot can also host one API seat: `api.gather.run` prepares and ticks
the genuine Gatherer card inside the slot with the slot's own ledger, and
`api.snapshot.gather` reports its live session; `api.combat.fight` runs one
fight of the native Combat machine the same way, and `api.snapshot.combat`
reports its live session. `api.questPaths()` synchronously reads the embedded Path
index without a seat. Each row reports its authored `draft` status. Listing a Path
does not grant permission to start it in a release build.
`api.questProgress({ quest })` runs one owned progress read in the same seat —
tab colour first, then the quiet host journal read only when the colour is
in-progress and the released Path has journal rules. While the seat is live the
host owns the slot's foreground: only the script's game rows are drained and
dropped at admission — never dispatched, never deferred. A `questProgress`
read while a gather or combat session is live — and a gather `run` or combat
`fight` while a read is live — is refused `busy`. Control rows
(`gather.stop`, `combat.stop`, run-policy) still pass while paused. BroadcastChannel
open/post/close, inspect-route requests and acknowledgements, and host-local
camera yaw writes survive foreground admission, but stay queued while the Load
slot is Starting or Paused, even offline, held, or without a snapshot. They
follow ordinary dispatch after Resume.
Held reconnect walks and the host's carried walk are discarded while the seat
owns the slot, not saved for replay after it ends: an old route must not regain
foreground authority after a native session. The carried host walk is not counted as a
dropped script row. When the session ends ordinary game dispatch resumes.
The Load-slot seat's worked example is
`crates/script-js/examples/gather_quest_v2.ts`: one Power-mode gather session
to a drop quota, then one read-only `questProgress` check, with no script game
actions. See [js-api-v2.md](js-api-v2.md) "Worked example: GatherQuest v2".
The combat seat's example is `combat_showcase_v2.ts` (melee, ranged and magic
fights, prayer, eating and a clean stop); see "Combat sessions" there.

An offline slot logs in while a login is wanted (auto-login or a Log in) or a
script is running or paused on it (rs2b0t's `autoLogin || scriptActive()`,
re-evaluated on every title-loop pass), unless the operator logged the slot
out. A dropped connection relogged that way pauses a Load script whole: every
await, step machine and task runtime stays, their clocks and the `Execution`
wait clock stop, and the script resumes on the relogged session's first
tick. A repeated-exit guard parks automatic login but holds the work the same
way; an explicit **Log in** clears the guard and resumes it. The slot then
re-sends the script walk it was following, and the last eight walk, walk-near
and abort-walk requests the script queued that never reached the dropped
connection. Other unsent requests are dropped; their owners retry on their own
timeouts. An operator logout, Stop, or slot removal ends the session instead:
the in-flight machine rows and task runtimes end (`aborted`, `reset`). Compiled
scripts end their live step at either boundary.

### Quester queue and provisioning

Quester uses the ordered `crates/script/paths/289/index.json` release roster.
Release builds accept only rows with `"status": "qualified"`. Currently, only
The Restless Ghost is qualified. `quests` selects quest IDs. An empty list
queues all qualified Paths in roster order. An explicit draft quest or
priority pick refuses Start with the typed `unqualified-path` reason. The
reason names every refused guide and the setting that allows them.
`order_override` prioritizes selected IDs and `skip` excludes IDs.

The `include_draft_guides` setting (label "Allow unqualified guides", off when
absent, the key that 0.2.8 saved) lets Start run unqualified guides. With it
on, explicit `quests` and `order_override` picks start, and an empty `quests`
list queues every draft guide too. `prepare` then logs one `Warn` line that
names the unqualified guides (`unqualified_warning`), and the pre-start
disclosure shows the same text. The quest pickers offer draft rows while it is
on. Qualification tests can also admit drafts through `host-play/test-support`,
which enables `script/test-hooks`.

`partner_account` and `gang` are per-account settings, not bulk-copy settings.
Partner selection uses configured vault identities, including saved accounts
not currently loaded.

A roster row can be unavailable on this server: it carries `name` and an
end-user `unavailable` reason instead of being released (it may keep its
authored `file` for validation). The queue keeps such a row blocked with that
reason and never compiles or starts it; an empty selection leaves it out, and a
selection of only unavailable quests refuses Start with their reasons. Quest
pickers list it as non-selectable, and a stored pick shows the reason.

`crest_gauntlets` is also per-account: `chaos` (the default), `cooking`, or
`goldsmith`. Runtime account choices are available to quest handlers when a step
begins, without specializing the shared compiled Path. Omitted saved values use
`chaos`, and unknown or random values are refused.

In the panel, edit these settings in **Script prefs**; in the TUI, use **Params**.
For The Restless Ghost alone, set `quests` to `priest` while stopped, then Start.
The embedded index also retains drafted Paths for qualification work.
`api.questPaths()` lists their metadata, but release Start accepts only explicitly
qualified rows. Embedding a Path does not qualify it.
The roster also carries one unavailable row, Haunted Mine, which pickers list
as non-selectable with its reason.

`max_deaths` defaults to **2**, using the Gatherer's `maxDeaths` limit policy:
two deaths can recover, and the third stops Quester as blocked with a
maximum-deaths reason. The count spans the queued Paths in one run.
The additive setting keeps schema version 3; saved records without it receive
the default. An explicit Start begins a new death allowance.

The pair machinery below is Path-authoring reference (no bundled Beta 2 Path uses
`partner` yet): Shield of Arrav and Hero's Quest require two accounts explicitly
running their own Quester in the same Play, with reciprocal partner settings and opposite
effective gangs. A separate panel or TUI process is not the same Play. The owned
Arrav journal determines existing membership; an unjoined account must explicitly
choose its irreversible gang. Conflicting or ambiguous membership blocks before
either account joins. A completed quest does not enlist a partner.
Starts and queue order need not match. An account waits up to ten minutes of
active admission time for its saved partner to Start, become ready and reach
the same compiled paired Path; expiry parks the Path with
`partner admission timed out; Stop and Start both accounts`. A peer on an earlier
solo row or a different Path is not reserved, cancelled or suspended by that wait.
When a same-Path lease ends before its peer joins, the reservation is released
without cancelling that peer's run; only joined sides are cancelled.
Beginning a handoff while the peer is held also waits, without spending failed
attempts or reserving either account, for up to ten minutes of the actor's active
time. Expiry parks with
`partner phase begin timed out after 10 minutes of active time; Stop and Start both accounts`.

Gang proofs belong to the current run, selected content and world. Outside a
reserved phase, losing readiness clears the cached proof; the same run rereads
its own Arrav journal before continuing. A transient reserved-phase hold retains
the role's owned proof without opening a competing journal transaction. Changing
world or losing the session clears the proof and revokes the phase.
Saved profile names remain exact vault identities. In-game counterpart matching
uses the client's account ID, which treats case, spaces and underscores consistently.
Two saved names for the same in-game account cannot form a pair.

Each handoff reserves a finite reciprocal phase and dispatches only the actor's
own role action. Trades check the configured counterpart and exact unnoted offers
on both offer and confirmation screens; acceptance clicks do not prove success.
Both inventories must prove the transfer. Stop, Pause, removal, session loss or a
failed role revokes both phase-owned action authorities before queued work drains.
Transient guardian, readiness, welcome and same-session boundary holds retain a
reserved phase. Either account's hold fences both accounts' phase actions and
pauses the ten-minute inactivity deadline until both accounts are ready again.
The phase's total limit remains **sixty minutes of wall-clock time**, including
all holds; expiry revokes both reservations and parks with
`pair phase exceeded 60-minute wall-clock limit; Stop and Start both accounts`.
Death, an actual session loss, or the explicit revokers above still cancel the phase.
The peer blocks rather than being stopped or automatically restarted; explicitly
Start both accounts again after inspecting server-side items and quest progress.
Transfer recovery checks bounded native backpack receipts from the matching active
reciprocal roles. A missing local shield half is not collected again when its
counterpart already holds that half or the resulting certificates. Missing,
stale or mismatched peer evidence remains unknown; it is never treated as an
empty backpack or replaced with a saved session counter.

A paired waiter, including admission before a lease exists, suspends only its
own gameplay-wedge clock. The actor's gameplay watchdog and both scheduler
watchdogs remain live. New observed gameplay from a
joined role, or a peer bound to the same compiled pair, can extend a phase's
ten-minute inactivity bound, never its sixty-minute wall-clock total bound.
Unrelated gameplay, polls and duplicate receipts cannot extend either deadline.
Retryable trade-start conditions keep the planned transfer and wait for the next
eligible frame. A trade's own limits (`timeout_ticks`, the waits for the other
account's accept and for the screen to close, and the cleanup limit) count observed
game ticks on which the run is driven and its pair is ready: a transient hold
spends none of them. A failed, still-owned trade enters bounded cleanup, one
close-modal request, and retains the original failure until screen closure is
observed and debounced or the cleanup deadline expires. Revoked owners cannot
send cleanup input.

Miniquest Paths use an owned typed progress reader instead of inventing a quest-tab
row. The reader runs initially and after advancing steps, and only matching fresh
run, selected-pin, binding and role evidence is accepted. Nearest-first sequences
choose the closest uncompleted authored anchor; unknown guards still block selection.
For `talk`, `interact`, and `use_on`, that anchor is the authored approach `anchor`,
not an exact `target.tile`. Nearest-first compilation refuses a step without that approach anchor.

A Path's existing preparation worker loads selected gathering data for any
`gather` step in its preludes, sequences, acquisition recipes or role's
`progress_reader`. Gang-specific compilation uses that same worker capability.

Progress returned by a completed step must be newer than that step's begin
stamp and must have the same stamp as its final outcome. These are separate
checks: matching outcome and progress stamps are required, not stale evidence.
Future or foreign-run evidence is never accepted.


Quester uses the Gatherer's slot-retained recovery lifecycle: watchdog
recreation and reconnect preserve its death count, consumed chat watermark,
last quest stand and completion count. An old death
message does not count again; a new one received during recreation still does.
The shared slot watchdog walks a displaced Quester back to that stand without
recreating its instance. If it must recreate the card, Quester rereads server
quest evidence instead of treating its discarded local step cursor as progress.
Operator Stop releases retained run memory; Stop/Start begins a fresh budget.

The Quester's no-progress window counts unchanged step boundaries (warn at
three, block at eight), not time spent paused or held. Pause/Resume, guardian
holds, reconnect and death reset that window, including ineligible frames
without an explicit hold callback. This remains distinct from the shared slot's
wall-clock wedge clock and Gatherer's eligible-gameplay-tick idle bound.

Rust-native cards and the compatibility clue machine observe death through the
same death-chat latch. Quester, Sherlock and compatibility clues temporarily
suppress work at zero HP while the content's delayed death message or restored
HP is awaited. HP alone neither spends a death allowance nor terminates a clue;
lethal damage must not turn an active Quester dialogue into a living-player
combat interruption. A new death message cancels the current clue without
counting it as solved, even while held or after HP has already been restored.
Posted compatibility arguments cannot manufacture a death observation.
Sherlock retains its consumed death-chat watermark across watchdog recreation,
so a death received in that gap suppresses new clue work once rather than
being discarded as the recreated card's initial chat baseline. Operator
Stop/Start discards that retained watermark and begins a fresh baseline.

Running Load cards can exempt explicitly named random events through their
cached `ignoredRandoms()` list. The event is still published, but the guardian
does not act or hold for that event. Unlisted events and inactive cards retain
host guardian handling; this is not a general-purpose decline hook. Ignoring
Maze or Mime declines the guardian's solve/hold, not the slot's terminal
`random-trapped` protection if the script is left unheld on the trap square.

Eligibility publishes DONE, READY, or BLOCKED with the requirement's reason.
A members quest is BLOCKED on a free-to-play world (`quest requires a members
world`) and while the world's membership is unobserved.
Item requirements gate a new quest, not an in-progress quest whose hand-ins
already consumed them. An unread bank is unknown, not an empty bank: a
`must_have` item blocks only when the pack, the worn items and a bank seen open
this login together hold less than required. An unseen bank, or one known only
from the saved record, never blocks, and a worn item counts as carried.

An unobserved quest-list family waits without compiling a Path or sending gameplay
effects for up to 30 seconds of eligible active time. It admits automatically when
the family arrives; otherwise it blocks with normal-login recovery instructions.
Missing individual quest rows and unknown colours remain fail-closed. Excluding
every selected quest is a blocked queue, not successful completion.
The existing panel script section and TUI status show the native phase and the
current wait or refusal reason, including how to resolve it before Stop/Start.

For Paths that do not own their inventory, provisioning checks the pack before
withdrawing or acquiring supplies. It preserves record items, tools and floats;
there is no unconditional inventory freshen or deposit sweep. Preparation banks
only enough unrelated rows for the next withdrawals or acquisition. Completion
ends in place, and the next queued Path assesses the inventory it inherits.
An `acquirable` row with `acquire: null` is a best-effort bank withdrawal hint;
its authored Path steps perform acquisition. Future authored goals are not
reserved as simultaneous inventory needs, and hints that cannot fit are deferred
to those steps. Missing `must_have` supplies still block. Tools are preservation
hints only: missing tools do not cause a scan or withdrawal. An active recipe's
declared inputs can independently request those items.
Missing coin and active-loadout carry floats scan an unknown bank and draw
available stock when it fits; a float that doesn't fit is skipped, since floats
are optional. Held floats skip that scan. A satisfied float is latched for
the pass rather than replenished after every dose or meal; death resets those
latches. Paths marked `owns_inventory` retain their authored inventory steps.
Automatic coin funding is not provided.

Needs are planned from the account's bank memory. The host keeps one per
account: the rows of the bank as last seen open, saved through the process
local-state service into the state database `<state root>/state/state.sqlite3`
(the state root is `~/.274bot`, resolved once at launch) when the bank closes
and loaded at login as an advisory hint. Each hint is stored under the account
and the revision and content it was observed under, so a hint from other
content is a separate hint: it is neither loaded nor overwritten. A hint file
of the previous format, `<state root>/bank-hints/<profile>/<account>.json`,
is imported once, at the account's first read: the rows and their observation
time become the hint of the launch's content, a file that records another
content waits for that content, and the original is kept as
`<account>.json.migrated`. A file the host can't read (a field named twice,
another account, an old format, broken rows) is refused with one log line that
names the file, the cause and the remedy, and the memory starts unknown. A file
carrying a field this build doesn't know imports read-only: its hint loads but
is never rewritten until `state bank-hints accept-projection` is run for it.
After the import the files are not read again. After a new login the rows stay but
count only as that hint until the bank is opened again. A bank never seen costs one scan trip,
and a shortage that only the saved hint predicts costs one verifying trip. A
shortage in a bank seen open this login is final: a required provisioning item
blocks in place, and an authored `bank` `withdraw` refuses before any walk with
the counts (for example `need 300 Coins; held 0, banked 0`); with `partial_ok`
it refuses only when none of its items is obtainable. The Quester keeps no bank
table of its own, so Stop/Start and watchdog recreation do not forget what the
bank held.

Acquisition recipes can call other recipes with `acquire` steps. The compiler
binds dependencies first and compiles each recipe once, independent of its
declaration order. A chain can contain at most 32 recipes. A cycle returns
`recipe-cycle` with the cycle's recipe names. A missing dependency remains
`unresolved-recipe`; excess nesting returns `recipe-nesting-limit`.
A scan inside a nested acquisition recipe needs no receipt hand-off: the host
observes the open bank into the account's bank memory every frame, so later
children and settlement predicates read the stock the scan saw. This applies to
authored acquisition steps and loadout provisioning.
Recipe settlement receives its completed child's outcome, including outcome facts.
An observed empty bank is known zero stock; missing bank evidence remains unknown.
Finishing an acquisition outside the bank leaves the memory alone: inventory
changes do not change bank stock. Cancel or Stop discards pending child evidence;
the memory belongs to the host, so a recreated Quester reads the same rows.

When an acquisition child fails, parked status retains its recipe and child
step IDs alongside the failure reason. A settle-timeout park shows the timed-out
step and its index while keeping the existing runtime reset to the stage's first
step for retry selection; Start still rereads server quest evidence. Panel and
TUI consume the same status fields.

Path loadout headers use selected item aliases, such as `rune_scimitar` and
`4doseprayerrestore`. Compilation builds the display-name rows consumed by
Loadouts. Ordinary native loadout actions, readiness checks and provisioning
preserve authored aliases' exact item IDs and stackability even when names
collide. Combat-kit worn and carried items still resolve by display name.
Operator overrides remain ordinary display-name Loadouts rows.
Certificate aliases in either header section are rejected before that conversion;
the shared display name must not erase a certificate's distinct item identity.

An authored `loadout` step waits for posted inventory and equipment before
planning bank or equipment actions. A newly observed held carry can satisfy the
step without an unnecessary withdrawal.
The wait shows `Waiting for inventory/equipment observation`. It has a
30-second active-time limit. Missing observations at that limit park the step
with a `needs-evidence` reason, rather than waiting indefinitely.
A loadout trip does not close an open bank before its equipment request; the
Wear interaction closes the bank itself, and an exclusive loadout's Unequip
of extra worn items closes it the same way on 289. A carry-only loadout
leaves the bank open for the next bank run to reuse.

Native Quester and Gatherer bank selection chooses the eligible, routable bank
with the lowest walking-route cost in ticks; teleport grants and held runes do
not change that ranking. A bank must have usable packed or declared access.
For a packed booth, selection routes to every usable access tile of the chosen
stand in one multi-goal search and returns its cheapest reachable approach.
The catalog tile need not be one of those access tiles. An unreachable staff-side
tile cannot displace a reachable public approach.
Standing near a bank across a wall is not proof of reachability. A selection
timeout may offer an air-nearest candidate, but the subsequent walk must still
route successfully and fails closed otherwise. Compatibility bank selection
and `WalkNearestBank` retain their frozen four-tile shortcut,
500,000-expansion budget, five-second timeout and air fallback.

If strict native bank selection finds no route, it can diagnose an `Unknown`
quest gate that a catalog-backed journal can establish. The existing prerequisite
owner reads and closes that journal, then reissues selection with the original
arguments and grants. Gatherer, acquisition and bank-opening callers share this
owner. A proven-false gate stays closed, and a strictly reachable candidate wins
without a journal read. Failed or inconclusive reads do not select a bank.
The journal and reissue limits do not change. A genuine `NoPath` keeps its detail.

An authored Path bank tile is not an exclusive destination by default:
`{"tile": [3092, 3242, 0], "source": "author reference"}` still selects the
cheapest routable bank. Add `"required": true` only when that particular bank
is necessary. Required tiles must resolve to an eligible named bank with access
and a successful route; an unmatched or unreachable required bank refuses
rather than substituting another bank. `"bank": "nearest"` is unchanged.

The native status producer exposes active quest progress under `quest`, its
name under `display`, queue states, requirement and provisioning details, and
step/session counters. `required_vs_live` counts skill gates; `required_<skill>`
and `live_<skill>` carry integer base levels (a missing live field means
unobserved). `tested_stats_warning` reports absent qualification or levels below
the recorded profile. An active draft Path adds the short status row
`draft_status: Untested draft Path`. `journal_lines` is sent only once after a
fresh read; consumers retain the last received lines. These fields add no
panel window or TUI pane.

### Quester combat outcomes


Path combat supports `"tactic.style": "ranged"` and
`"tactic.ranged_style": "rapid"`, `"accurate"`, or `"long_range"`;
`tactic.ranged_style` defaults to `"rapid"`. `melee_mode` is only valid with
melee combat and is rejected when the tactic style is ranged.

A ranged swing is counted from each new server animation instruction for the
local player (one of the selected RANGED sequences: bow, crossbow, thrown
weapon), including repeated instructions with the same sequence ID. A reception
serial and the instructed sequence survive rendered-frame advancement and expiry,
so rapid shots are not lost when successive snapshots show equal or increasing
frames. The animation instruction and projectile are sent on the attack tick;
that instruction refreshes both the swing count and the weapon-rate clock.
Projectiles are not used for counting, so another player standing on the same
tile, idle or shooting, neither hides the bot's shots nor adds swings of its own.
The post-kill sweep attempts
at most four ammunition stacks, ignores only the confirmed corpse's residual
threat row, and aborts for other live threats or a respawn in the same NPC slot.

Ranged and magic use one shared combat core. Every ranged qualification cell
requires the no-melee-offensive-prayers oracle: no offensive prayer button
(including 5619/5620) is accepted, and observed varps 93/94 remain zero.
Protection timing is tri-state: an observed enemy onset requires timely
protection; `not_applicable_no_onset` requires a complete report-bounded capture
with the exact enemy continuously present beyond melee distance, no attack
animation targeting the player, and no player HP decrease. Missing evidence
cannot establish that outcome. Only Fight rows create a restore-terminal
obligation; a Prep `[protect, wear, wear]` plan is legal. Ranged live
qualification uses the natural Warlord and his dialogue
after account-only quest-state staging; it does not create the target NPC.
The server-only `treequest` seed is acknowledged by its cheat response, not a
client varp publication. The natural actor can wander nine tiles from its map
anchor; subsequent dialogue follows its observed index rather than assuming
that it remains on the anchor.
Each combat live run requires `BOT_CACHE_DIR` pointing to its own writable
APFS clone of the retained cache snapshot, plus `BOT_ENGINE_DIR`,
`BOT_NAV_PACK`, and `LIVE_EVIDENCE_DIR`. Set `BOT_GAME_PORT` and `BOT_HTTP_PORT`
to the shared engine's assigned ports. The harness never writes the retained
snapshot.

During a multi-kill combat or acquisition step, status exposes the latest
completed combat sub-operation, including its end, exact target and evidence
stamp, even while the enclosing step remains pending. A new receipt publishes
on change; unchanged polls do not allocate or republish it. These intermediate
status fields do not complete the step or replace the final outcome used by
Path predicates.

An advancing combat step that killed an NPC rereads quest progress only once
that NPC has left the scene, bounded at six observed ticks: the content writes
the quest's progress from the NPC's death queue, after the step has already
seen zero health.

Loot is optional: an unreachable drop is skipped and the combat step continues.
`loot: [{"obj": "selected_config", "qty": N}]` uses `N` as an inventory threshold
for optional per-kill looting, not a promised total. A loot phase may finish
below that threshold; authored `until` or `settle` must prove any required total.
Manual movement, cancellation and missing-evidence outcomes still end the
operation. Non-loot Reach door-recovery failures still park Quester.
Combat `finish` answers its dialogue through the shared selector: flat `prefer`,
`choose`, `strict` and `line_rules` fields select exactly as `talk` does, and
`max_ticks` measures observed game ticks, not host polls.

### Dialogue page acknowledgements

Native and compatibility dialogue acknowledge Continue and answers only when
the chat root, Continue visibility, or modal-page content changes. Modal content
includes every body text line and each option's component id and text; a new
chat-history ring line is not page progress. The host computes the shared native
fingerprint and sends one `u64` in the existing FlatBuffer snapshot, rather than
copying modal text into JavaScript. An unchanged page times out without repeating
the action. A Continue page or a new chat root is answered on the tick it is
first observed; a page that changed text on the same root, or that offers no
input yet, waits one tick.

Selected dialogue UI identities distinguish the generic `scroll_root` used by
pirate scrolls from `quest_scroll_root`, which the authored quest-completion
script opens. These are packed identities, not a general mapping for custom
scroll variants.

Closed chat completes after one quiet game tick, counted from the observation of
the close, unless the step authors `gap_ticks` (1–30) for an NPC script that
closes the chat and delays before its next page. Observed inventory changes,
server-driven player movement, new game messages (scripted `mes` output) and
active scripted animation extend that gap by the same amount, using the same
finite per-dialogue budget. An unchanged player position is not activity and does not
delay completion. A chat page that opens after the driver closed its own quest
scroll (a level-up page after a hand-in) is drained as part of the same
dialogue.

Native continuation treats a visible Continue-only page as active dialogue,
even when no chat root is posted. A health-bar window does not interrupt that
visible page; an observed closed page during combat still interrupts immediately.

### Quester dialogue and item operations

`talk` accepts `line_rules: [{"when_line": "page text", "choose": "option text"}]`
and `strict: true`. A matching current-page rule selects first, followed by a
one-based `choose`, then the ordered `prefer` list. Strict mode refuses an
unmatched or ambiguous option without sending an answer; non-strict mode
retains the final-option fallback for pages the step itself opened. A `talk`
step that adopts an already-open page (no Talk-to sent) answers only through
its own `prefer`/`choose`/`line_rules`, never the default last option.
`continue_only: true` omits `npc` and drains an already-open conversation
without talking or walking, under the same adopted-page rule.

On revision 377, a nameless placed NPC config can use its observed current
form. Declared static operations must include Talk-to; the current snapshot
must also expose Talk-to for that exact placed type before interaction.
Null or non-talkable current forms cannot be opened. Compilation never
replaces the configured type with a static leaf. Revision 274/289 is unchanged.

`interact` and `use_on` share one dialogue policy. `"continue"` drives strict
Continue-only continuation and refuses an unconfigured menu. The options-object
form uses its authored answer rules and `strict` value. Both forms expect a page
after every accepted round, including every `until` round. No page after the
bounded opening wait fails with `expected dialogue did not open`.

Omission is strict Continue-only for observed chat pages and selected Scroll/Book
pages. It drains Continue pages and refuses option menus without sending an
answer. It leaves unrelated main interfaces untouched. If no page opens, the
operation waits for acceptance and a newer evidence tick with an observed player
who is not moving and has no primary animation. Scene targets also need
post-acceptance movement or a primary animation unless the target was already
within interaction range when the click was chosen. A fresh idle tick is required in either
case. Adjacent instant scene actions can therefore settle without visible
activity, while a distant target still requires activity. Loc/Npc/name
interactions require their own accepted dispatch receipt. This observation
boundary covers pages that open on arrival or during the primary animation,
without a fixed no-page delay.
With omitted dialogue, reaching the `until` count completes immediately, even
if a page is open or an optional dialogue driver is active. The step does not
adopt a newly observed page or continue draining an existing one; any remaining
page is left to the next owner, whether it pre-existed, was opened by the
accepted action, or appeared while a dialogue driver was waiting. Other
omission-mode success conditions still use the no-page boundary above.
`settle_ms` bounds the step even while a page is open and is not extended for
dialogue draining. A count observed on the exact deadline tick can complete;
one first observed later times out.
Use explicit `"continue"` when content requires a page, or the object form when
it requires menu answers. Explicit `"none"` never touches dialogue and leaves
those pages to the next owner, including during count repetition.
A Continue-only page remains active even when its chat root is absent.
Selected `DialogueUiIds` provide only source-proven main `scroll` and `book`
identities. Book forwarding resolves the script's forward handler separately
from its last-page visibility marker; generic component names in revision 274
are not guessed from their numeric ids. These facts are part of the pinned
main asset and its source provenance, not the opt-in `DebugCatalog`.
Message and object-box `mesbox` pages are chat surfaces and keep the ordinary
chat continuation path.

The shared continuation driver closes a selected main scroll and advances a
selected main book until its last-page marker permits closing. Each action
waits for changed page evidence or observed modal disappearance. Unsupported,
ambiguous, missing-control or unchanged pages fail without a guessed fallback.
`Dialogue::owned_chat_page` borrows only the first chat page from that driver's
accepted NPC Talk request. It requires a newer game tick and a change from the
pre-Talk page, and returns no page after Continue or an answer is emitted.
A Main modal that is neither a selected scroll nor a book can only be new
while the driver is on the chat surface. When it replaces the chat page after
the driver's own accepted, fresh Continue or Answer (for example `set_sail`'s
`if_openmain(ship_journey)` after a boat or customs answer), the conversation
completes and the step's `settle` judges the outcome. The same modal after only
the Talk-to, or after a refused answer, still fails.

`interact` accepts `target: {"held": "death_iou"}` with an observed operation
such as `"op": "Read"`. It selects the exact inventory item and slot, verifies
the operation, and requires dispatch acceptance. The host revalidates the exact
item id and slot; substitution never falls back to a same-name row. A declared
approach `anchor` still applies to held operations such as Dig.

Loc/name interaction targets may add `tile: [x,z,level]` and `source` inside
`target` to select that exact loc. Without a tile the target is fungible: one
shared chooser serves interact, use_on, combat loot, the production loc trigger
and native thieving. It takes matching NPCs, locs or ground items inside the
anchor's area (anchor ± max(radius, 10); without an anchor, the player's
radius). Among those the live reach flood proves reachable, footprint and
wall-aware, it ranks by walking distance, with anchor distance breaking ties.
When nothing in the area is reachable, the step walks to the anchor area, or
nav-walks to the best match, instead of sending a click that cannot land.
Approach walks re-pick when a nearer reachable match comes into range (at most
three times per round, within 12 route steps). "I can't reach that!" fails the
attempt at once: the target is skipped for 10 ticks and another is chosen.
Without a posted flood, straight-line distance ranks the candidates.
`reachable_only: true` requires a candidate the flood proves reachable. `interact.until`
uses the same `{obj,qty}` inventory-count goal as `use_on.until`; while the
count is short, it waits for active work and re-arms after progress and idle.
With omitted dialogue, reaching the count completes immediately even if a page
is open or an optional dialogue driver is active. The step leaves any remaining
page to the next owner and does not continue draining it. `settle_ms` bounds the
step while a page is open and is not extended for dialogue draining.

If the clicked loc disappears or transforms, reach completes only after acceptance
of that exact dispatched interaction. It does not select a replacement. Authored
settlement predicates still prove the quest effect.

Exact native ground collection uses the same chooser with borrowed selected
IDs, an exact same-plane square and the current active-zone clip.
It ranks legal stands by route steps, then by item ID, plane, x and z.
Reach walks to that stand before Take. It never substitutes another tile.
A queued Take has no outcome deadline until the host dispatches it.
The bound is four later observed `PLAYER_INFO` ticks, including one missed
server input phase. Wall time and evidence-only polls do not advance it.
An exact-ID pack increase proves success and counts landed units.
Ground removal alone waits for one later player update before a zero-count
lost race. A decrease with identical copies remaining waits through the bound.
Lost races never add a failed-key penalty. An unchanged row and pack at the
bound can avoid that exact ID/tile/plane for ten ticks. The third true failure
excludes the key for the run. Capacity and duplicate refusals remain typed.
Exact-ground reach refusals never enter the legacy door fallback.

`use_on.target.npc` accepts one symbolic config name or a nonempty array of
fungible alternatives, for example `["sheepunsheered", "sheepunsheered3"]`.
All names resolve in the selected revision. The same reachable-target chooser
ranks every authored type together and keeps the placed NPC index on dispatch;
a same-name NPC outside the selected types is not eligible. A string keeps
its existing single-type behavior.

`use_on` accepts `target: {"ground": "blackcog", "tile": [2613,9639,0],
"source": "content provenance"}`. The optional tile selects an exact ground
stack; source and target item ids remain explicit. Inventory-item targets
dispatch through the host's canonical held-item operation, not an item alias.
With omitted dialogue and `until`, reaching the count completes immediately
even if a page is open or an optional dialogue driver is active. The step leaves
any remaining page to the next owner and does not continue draining it.
`settle_ms` bounds the step while a page is open and is not extended to drain it.
For omitted dialogue without a reached `until` count, optional dialogue drains
before product completion.

For a footprint loc, `use_on` walks to the selected loc's full rotated footprint
and waits for a legal approach side under live collision and force-approach
rules. Being inside the authored anchor radius alone is not interaction proof.
The selected tile stays fixed while approaching, and dispatch retains the exact
loc id as well as its display name; a nearer or co-located same-name loc cannot
replace it.
For an anchored loc, the settle deadline starts on arrival at the first legal
stand and is shared by all repeated `until` attempts; retries do not restart it.
An anchored `interact` or `use_on` on a straight wall (a door or gate, loc
shape 0) approaches from the player's side of the wall. From the angle-facing
side it walks to the facing tile at radius 0: the loc's own tile is across the
wall, so nav's tile arrival would drop the doorstep and leave only far-side
stands. From the loc's own side it walks to the loc tile at radius 1.

The `ground_item_near` fact may declare `at: [x,z,level]`. It then requires the
selected item id at that exact tile and within the declared radius; a nearby
natural spawn or same-name item cannot prove a pedestal placement.

The non-combat `setting` step takes `args: {"retaliate": false}` (or `true`).
The required state uses the observed `%option_nodef` value: zero is on and one
is off. It completes only after an accepted setting dispatch and the requested
state is observed, or immediately when that state is already observed. Unknown
state and rejected dispatch never prove success; the action has an eight-second
deadline. The `retaliate` fact takes the same args and remains unknown when the
varp is absent or invalid. Paths author explicit off/on steps when needed;
the family does not restore a prior state automatically.

### Bounded herding and direction seeking

`herd` selects a content NPC and operation, a named `goal` area, and an authored
`anchor`. Its `radius`, `max_ticks`, and `max_prods` bound target selection and
work. It pins one observed NPC, stages a legal cardinal push stand, and holds
running off while it owns the action. Movement, overhead text, and authored
settlement remain separate observations; a dispatched Prod alone is not arrival.
The `npc_in_area` predicate reads the selected NPC's network position in a named
area. An advancing herd step still polls its authored goal before another push.

`seek` uses a held item's content-defined directional hints to locate its
declared NPC. It follows only extracted messages and spawn regions, uses live
collision to select reachable stands, and retains bounded retry and lifetime
limits. Neither family establishes completion of an entire quest by itself.

### Quester magic combat arguments

The combat family accepts `tactic.style: "mage"`. Root `spells: null` (or
omission) keeps native strongest-castable selection; an explicit non-empty
`spells: ["fire_bolt", "Wind Strike"]` list resolves against the selected
spell facts and preserves its order for manual casting. Empty, unknown or
over-255-entry orders fail compilation. `fallback_spells: false` is the default;
`true` permits the native strongest-castable fallback when the fixed order is
exhausted. Spell-specific refusal and rune evidence still belong to the native
combat core.

Magic and ranged combat use protection prayers, not melee offensive prayers.
Manual casts are acknowledged by observed rune consumption; a silent settle
timeout is retried rather than treated as an autocast-arm failure. Open PvM
sends the targeted interaction and lets the server approach the target; it
does not perform a client-side magic range or line-of-sight check.
A fresh combat step can reuse an already-armed autocast spell only when the
current visible staff tab's selected-spell label exactly matches the chosen
spell and the armed-mode varp agrees. Missing, hidden, stale, or different spell
evidence retains the serial arming sequence.

Ranged Wear dispatch retains its slot-specific four-tick observation window.
If a stack leaves inventory before the equipment frame arrives, preparation
waits for that frame instead of treating the stack as exhausted. Protection and
food upkeep continue, but attacks do not resume while either ranged slot is
pending. Exhausting the existing settle/retry bounds remains a preparation
failure: bow ammunition reports `Ammo`, while a thrown weapon reports `Weapon`.

The retained-receipt oracle gates every magic and ranged cell on the absence of
melee offensive prayers. Protection timing is conditional on an observed enemy
melee onset: a continuously observed engagement with the same NPC always outside
melee distance and no player HP drop may record `not_applicable_no_onset`.
Missing frames or NPC observations cannot establish that exemption. Restoration
after Fight protection plans and the Killed/corpse/WindDown checks remain required;
the exemption is not evidence of timely protection against a melee attack.
Timing uses the first onset inside the reported combat engagement window;
a hit recorded during pre-Start staging does not set that engagement's deadline.
Both launch and no-onset distance evidence use network tiles and the NPC
footprint, not the interpolated rendered pose. Pickup receipts distinguish
single-row plan shape from stack accounting: an accepted Take with no observed
gain is not recovered ammunition. Start/end counts must reconcile observed
consumption and actual pickup gains, including content-voided Takes.
Offline magic replay stops at the same first full readiness predicate as the live
harness and also reports the verdict over the entire retained capture. Later
timeout-tail activity is not erased or relabelled as a fresh live pass.

### Quester player targets and the opt-in

A `combat` step may start a fight with a named player: `target: {"player":
"bob"}`, with the optional root `pvp: true`. The game allows player combat
only in the Wilderness and in a Duel Arena fight pen. Starting such a fight
needs one opt-in: the step's `pvp: true`, or the operator's global setting
"Start fights with players" (`pvp.start_fights` in the shared preferences, off
by default, in both the panel and the TUI). Without either the step fails with
the typed refusal `PvpRefused(NotOptedIn)`. The step reads the setting only when
it begins. A step that only defends (`target: {"attacker": {"players": true}}`),
and the bot's defence against a player who attacks it during any step, never
read `pvp` or the setting. The attack verb is the label the game gives the
player: `Attack` in the Wilderness, `Fight` in a duel. `target.player` takes
no `pick` or `not_targeting_others`.

### Exact loc use-on targets

Item/widget use-on dispatch keeps the exact loc tile and applies every supplied
loc name and id. Names compare without case sensitivity. If a supplied name/id
is absent from the snapshot, or the id and name disagree, dispatch sends nothing;
a co-located wall cannot replace the requested loc.

Native inventory-item targets use the host's canonical `inv` kind and retain the
selected target item id and slot.

### Quester expected combat handoff

A `talk` step may declare `expect_combat: {"npc": "desertminingcaptain"}` when
the conversation deliberately starts a fight. The config name resolves to an
exact NPC type. A combat interruption succeeds only when the local player's
observed NPC target has that type and targets the local player in return.
The NPC's own damage timer need not be set before the player retaliates.
The step returns a `HandedToCombat` receipt; wrong, missing, player or unrelated
targets remain **Blocked**.

Author the handoff with `"advances": false` and an `in_combat` settle, followed
by a `combat` step on the declared opponent. This avoids opening a progress
journal during the fight. The combat step may declare `"advances": true` once
the fight and its reward have settled. An ordinary dialogue completion retains
the normal talk outcome; `expect_combat` does not fabricate a fight.

A conversation interrupted by a real attack retries unless it declares a
matching `expect_combat`. The runner drops the step and selects again.
A Path-authored `combat` step selected by `in_combat` can fight the attacker.
Selection then begins the unsettled conversation again.
The interruption count belongs to that step and survives the guard's success.
Its `max_attempts` bounds the count, or 5 when omitted.
The last interruption fails with
`dialogue interrupted by combat (attempt N of N)`.
This covers `talk`, `interact`, `use_on`, and combat `finish` dialogues.
A conversation that the server ends without an attack retains its normal outcome.

### Quester combat-owned walks

A `combat` step may declare `cross: ["danger-zone-id"]` and
`guard: "protect"`, with the same meaning as the `walk` arguments.
The combat step's return-to-stand walks retain these permissions.
The crossing scope and protection mode are independent.
Crossing permissions do not enable protection.
Protection does not grant crossing permissions.
Omitted, null, or empty `guard` means no authored protection. Other guard modes
are rejected. Omission keeps the empty crossing scope and unprotected ordinary
return-to-stand walk.
An earlier `walk` step does not grant permissions to the combat step.
The regression matrix decodes authored combat arguments, compiles and begins
the plan, then drives native `TargetGone` and `Aborted` reports to assert the
emitted walks' crossing scope and protection independently.

An abort with a live attacker retains a safety owner rather than immediately
parking the step. Threat evidence requires an NPC facing or targeting the local
player together with an attack animation, attack spot, or recent hitmark on the
player; NPC health-bar visibility is not required. Product and live-proof
receipts use the same evidence predicate.
Ordinary abort walks retain food upkeep and the step's crossing permissions.
They request protection only when prayer is allowed and the player's Prayer
level can use Protect. Otherwise the explicit `food_guard` flag starts
food-only upkeep without prayer admission.
An exhausted escape sets `cure_guard` and disallows food. The host keeps held
cures usable under the slot's Cure poison policy, without eating or fetching
food. Named crossings do not restore food permission for that explicit request.
Other walk owners keep their existing guard settings. Disallowing food alone
does not create a host guard.
If no engaged actor was recorded, or the engaged actor is no longer observed,
retreat geometry uses the heaviest observed live attacker (the same shared
threat predicate). Retreat direction compares packet-time network tiles (the
player's and the attacker's), not interpolated rendered poses.
An abort walk names its goals. It does not pick one destination. The request
lists exact Area goal tiles in tiers, and the host router chooses among them.
The router owns reachability: it reads the baked collision and transports,
applies the account's own limits, and takes the nearest reachable goal of the
preferred tier before any goal of the fallback tier. Gatherer observation walks
use the same request type (`WalkGoals`). The adapter runs no reachability
search of its own, and a goal that the router cannot reach costs nothing.
The tiers, best first:

1. The step's authored `stand` and the standable tiles within one tile of it,
   when the stand lies outside the attacker's chase envelope.
2. Standable tiles beyond the chase envelope.
3. Standable tiles inside the envelope that are farther from the attacker than
   the player is.

The chase envelope is `2 * maxrange + attackrange` tiles from the attacker's
tile (`engine/src/engine/entity/Npc.ts:652-667`). Without a nav pack, every
in-bounds tile is a candidate. Without a named attacker, only tier 1 exists.
Each tier holds at most 512 tiles, so the two tiers of one request fit the
router's limit of 1024 goals.
A request names its first non-empty tier as preferred and the next non-empty
tier as fallback. An abort walk that fails while an attacker is live is a
failed route, not an end. The step plans again from the observed position, and
the new request prefers the next tier down, under the same guard, so food
upkeep continues. A pass makes one request for each non-empty tier: at most
three requests, or two when the Path names no stand. The tiers can share tiles
(a tile next to the stand can also lie beyond the chase envelope), so two
requests of a pass can overlap. The count limit holds regardless. Three is the
number of destination tiers that the content defines. It does not count compass
directions. A request ends with its walk receipt. If no receipt comes, it ends
when its observed-tick budget is spent. The step counts distinct game ticks,
one for each `PLAYER_INFO`, never wall-clock time. The budget is the walking
depth in steps to the nearest goal of the preferred tier in the live reach
flood (of the fallback tier when no preferred goal is in the flood), plus 12
ticks. The 12 ticks cover the engine's tick order and one dropped click that
the nav executor re-sends after 5 idle ticks, twice. A walk to a goal moves
at least one tile per game tick
(`engine/src/engine/entity/PathingEntity.ts:144-149`), so the depth bounds
its walking. The reach flood has no depth limit of its own, and the `script`
crate reaches nav only through `nav_planner::contract`, so it has no router
search bound to use. When no goal is in the flood (a route that needs a
transport, or no live flood), the walk has no tick budget and no clock. It
ends by its walk receipt or by the existing ten-minute active-clock deadline
of the walk machine. When the budget is spent, the step cancels the walk
and plans the next tier from the observed position, the same as for a failed
route. An abort walk that arrives while an
attacker remains, or a pass that spends its tiers, transfers into a guarded
hold. The hold continues eating and permitted protection even at high HP, and
ends only after three consecutive
ticks without threat evidence. There is no tick-based hold timeout. If no food
remains, protection is unavailable or disallowed, and an attacker is still
live, the hold instead starts one more pass of food-disabled escape requests,
planned from the position the hold observed, before parking. Without a live
attacker it parks after the threat-free horizon instead. The step never starts
a third pass. An abort makes at most six requests with a stand and four
without. When every request fails, the step ends with the last walk failure.
No claim is made that a reachable escape exists. When no tier routes, the hold
and its food are the last resort.
A combat step whose target is `attacker` and whose report is
`Aborted(Unattackable)` completes once the bot is safe: when a guarded escape
walk arrives with no live attacker, when the hold ends threat-free, or when a
food-disabled escape walk arrives and the step observes that no attacker is live.
The exhausted pass has neither prayer nor food, but can drink a needed held
cure. Arrival alone is not safety.
If an attacker is live or unobserved on arrival, the step plans the next tier,
and it ends with the failure "combat abort escape walk arrived without proof
that the attacker is gone" when no tier is left. The step keeps its combat
receipt, so `combat_end: aborted_unattackable` selects the caller's walk that
follows. Every other abort still ends the step as a failure.
Cancellation releases protection owned by the hold.

**Known limit (retreat destination).** The escape goals lie beyond one chase
envelope of the attacker, or at least farther from it than the player is. They
do not avoid other aggressive NPCs, so an abort walk can end beside a new
attacker (the guarded hold then handles it). Choosing destinations away from
aggressive NPCs is not implemented.

**Known limit (WindDown gap).** Every `Aborted` combat end first enters
WindDown, which turns all raised prayers off and reports only once they are
observed off. The abort walk or hold then starts a new guard with an empty
threat set, which raises Protect again only after it observes attack evidence
and the varp echo. In that window (about two to four ticks, enough for one
Warlord swing) a step that authored `guard: "protect"` is unprotected. This
matters most for `Aborted(Unprotected(NoFood))`, which fires at the emergency
HP line. It affects only steps with `guard: "protect"`; Prince Ali Rescue's `jail-clear-guards`
combat step uses it. A later change should hand the raised prayers from an abort with a
live attacker to the abort walk or hold instead of sweeping them.

Abort qualification records the step's prayer permission independently of the
player's Prayer level. A protected hold must prevent HP loss; a food-only hold
may take damage, but must keep HP positive and eat at the guard's food line while
food remains. Exhaustion requires an escape pass, not an unguarded
park under a live attacker. A safe hold terminal requires observed disengagement,
and a verified no-threat abort is a separate outcome that does not qualify the
live-threat cell.

The shared combat request's acquisition radius defaults to twelve tiles.
Quester combat tactics require an explicit `engage_radius`; a ranged tactic
authored with radius six cannot acquire a target nine tiles away. Ranged live
qualification fixtures use a radius of eleven to cover their distant staging.

### Quester journal reads

On 377, a green row for the active quest supersedes an in-flight stage
journal transaction. The native context and selected game data must both
select 377. The runner cancels the obsolete read, releases its quiet lease,
and uses the existing terminal-colour resolver. It neither closes the
completion scroll nor fabricates journal lines.

Another quest's green row cannot trigger this handover. The 274/289 reader
path and foreign-root/title checks are unchanged.

Native Quester dialogue completion requires its end gap of observed game ticks
with chat closed (one by default, or the step's `gap_ticks`), rather than an
elapsed host-millisecond gap. Inventory changes and
active scripted work may re-arm this gap using a finite budget. This drains
delayed reward/work pages without allowing unrelated activity to wait forever.
Combat interruption requires all four facts:

1. The chat is closed.
2. The client's `in_combat` flag is set. It lasts about 6 seconds
   (300 client cycles) after a hitsplat.
3. A visible actor targets the player. The player's own target counts only
   while that actor remains in the scene.
4. An attack reached the player after the dialogue began.

A projectile aimed at the player is an attack.
A player hitsplat, animation or spot animation requires additional attacker
evidence: an animating actor targeting the player, an adjacent hostile NPC
other than the conversation partner, or a fight observed during the conversation.
A health-bar window left raised after a kill does not establish a fight.
Scripted damage, poison damage or a climb animation alone does not establish
an attack. The shared rule is `AttackMarks::attack_landed`.
The `dialog` family uses the same rule, but does not track its conversation
partner, so it also treats an adjacent partner as an attacker.

A conversation inside an earlier combat window completes normally without a
new attack. A real attack produces an explicit interruption outcome, including
during dialogue opening or page acknowledgement.
Without a matching expected-combat handoff, Quester neither settles the step
nor requests an advancement journal read.
The runner selects again and retries within the step's bound.
It does not fight automatically. The Path must supply a reachable combat guard.
See "Interrupted conversation" in [Write a quest guide](../scripting/quest-guides.md#gaps-waits-and-combat-finish).

A journal transaction
that loses ownership or becomes transiently busy is retried only after both
main and chat modals have been observed closed for three game ticks. Unknown
modal observations or reopened modals restart this quiet interval.

A logical progress read allows at most three journal transactions, each with
at most one quest-row click; adopting an already-open matching page also
consumes a transaction but does not click. Exhaustion parks and reports
`journal read retry limit reached` alongside the transient failure reason.
Successful reads reset this budget; an explicit Start begins a fresh budget.
A chat modal at read
start waits within the existing bounded read window; if it remains occupied,
the parked status names the chat root and text. The exception is a chat
continue page that no live step or provisioning run owns, such as the player
chat a zone trigger opens after a walk settles. Nothing else would click it,
so the read drains it with the shared dialogue continuation driver (Chat
continue clicks only; a menu is not answered, and a scroll, book or other
main modal the page opens ends the drain untouched) and then retries. A page that a live
step's dialogue owns stays busy for that step to advance. One read allows at
most three drains within 30 s of active time. A page that keeps reopening then
parks with its chat root and text. Modal ownership, quiet leases and
Stop/Pause revocation still govern all captures and closes.

### Quester finite gathering

The `gather` step reuses the Gatherer's native resource action for Woodcutting,
Mining and Fishing. If no method-usable tool is carried or equipped, Quester's
Provisioner can withdraw one compatible tool from the bank using its normal
scan, capacity and withdrawal path. It does not bank the inventory goal, run an
area loop or survey the map. Declare exactly one selected `resource` key or
`method` ID, an `until` inventory goal, and the outer step's `advances` value:

```json
{"skill":"mining","resource":"copper","until":{"obj":{"id":436},"qty":1}}
```

`until.obj` accepts a selected alias or a closed exact `{"id":436}` selector.
`qty` accepts a positive fixed quantity or the shared counted-progress quantity.
Optional `anchor` is `{"tile":[x,z,level],"source":"content citation"}`.
`radius` defaults to 12 (1–32); `settle_ms` defaults to 120000 and must be positive.
The deadline covers the whole step, including waits for usable observations.
Admission checks selected effective skill, tools, bait, membership and products.

Set the outer step's completion `skip_if` to the same held-count
`item_count_at_least` predicate as its `settle`. A staged Path can reselect
the current stage; this guard skips an already-satisfied gather goal instead
of selecting it again.

Fishing Contest's selected method is `fishing.0_41_53_sinisterfishspot.op1`.
It requires Fishing 10, a rod and red-vine worms, and awards carp but no Fishing XP.
The authored quest Path owns its quest-stage gate. Bonzo can consume the third carp
directly: use held-count goals for the first two catches and a quest-state handoff
for the third, not an impossible held count of three.

### Quester finite thieving

The `thieve` step selects a pickpocketable NPC by config alias or display name
with `target: { "npc": "man" }` and an `until` inventory goal. Item goals accept
a selected alias or an exact `{ "id": number }`; `qty` uses the shared quantity
form. Optional `anchor` and `radius` bound target search (radius defaults to 12,
maximum 32); `settle_ms` is a positive overall deadline, defaulting to 60000.
It reuses the native thieving action, checks selected level requirements, and
does not bank, train or silently retry a refused walk. Declare the outer step's
`advances` and completion `skip_if` predicate as for other repeatable-stage steps.

### Compatibility NPC pickpocketing

`Npc.interact('Pickpocket' | 'Steal-from')` remains a one-shot queued NPC
operation: an open or unknown chat modal and unobserved inventory do not
suppress the click. The host refuses only when an observed effective Thieving
level is below the selected NPC requirement; an NPC without a selected
pickpocket row defaults to level 1, and an unobserved stat does not refuse.
This intentional native-wins gate diverges from the frozen queue-only helper
because content itself checks `stat(thieving)` against the pickpocket row
(`content/scripts/skill_thieving/scripts/pickpocketing/pickpocket.rs2`).
`stat(thieving)` is effective level, so this check uses effective rather than
base level. It does not attach the native Thieving machine's attempt, stun,
completion, inventory, or dialogue policy to this compat click.

### Grinch ground-item collection

Grinch is a compiled native card in Browse. It does not create a V8 isolate.
Its schema version is 1. All 18 base item choices default to selected:
Easter egg (1961), Disk of returning (981), Half full wine jug (1989),
Pumpkin (1959), green mask (1053), blue mask (1055), red mask (1057),
Santa hat (1050), Christmas cracker (962), Red partyhat (1038),
Yellow partyhat (1040), Blue partyhat (1042), Green partyhat (1044),
Purple partyhat (1046), White partyhat (1048), Scythe (1419), Bunny ears
(1037), and Yo-yo (4079). Mask labels include their colour and ID.
Certificates and the worn Yo-yo variant are not choices.

`radius` defaults to 12 tiles and accepts 1 through 16. It bounds item tiles
in an inclusive square around the first ready tile captured by each Start.
The square uses that anchor's plane. Radius does not bound route detours or
the bank trip. Grinch also filters rows against the player's current active
zone window, so it ignores stale rows that lack later deletion updates.
It does not roam beyond the anchor square.

Grinch collects only selected base IDs. It does not collect a certificate by
name, use a cracker, wear or eat an item, or transform an ID. `bank` defaults
to **Nearest reachable** and uses the `named-banks` choices. The bank run
deposits selected IDs only, closes the bank, then returns to the exact
captured anchor before another selection. Nonselected inventory stays in the
pack. The `allow_wilderness`, `allow_danger_zones`, and `allow_teleports`
script grants default to false.

At the anchor with no eligible item and no active child, Grinch reports
`Waiting` with `waiting for items, r=<n>`. Collection, banking and return
report `Working`. A duplicate refusal excludes that ID until the next Start;
other selected IDs remain eligible. Saved settings return
`RestartRequired`: the active run keeps its settings, and the next Start
validates the saved choices and captures a new anchor.

#### Not in this release

Grinch inherits the shared bank kernel's wall-clock settlement floor. That
floor is deferred to the shared bank endpoint and is not a Grinch release
gate. This documentation does not claim historical discontinuance for any
item or completed S4 live qualification.

### Gatherer gathering and supplies

Gatherer supports Woodcutting, Mining and Fishing with a usable carried or
equipped tool, at the Start area, a named Site, a Custom location or an Auto-selected area.
Power mode drops selected logs, ores or fish in bounded batches, counts drops only after their slots are observed
empty, and retains confirmed partial-batch progress across interruptions.
Unsettled drops are retried even after their dispatch receipts age out.

Gatherer resource and tool-use gates, and Quester gather admission, use the
observed effective skill level: boosts can satisfy a gate and drains can block
it. Equipment's separate Attack requirement still uses base Attack.
An ordinary Gatherer server supply refusal returns to modal tending and
supply revalidation; it is not a terminal native `action-error`.

With random-event handling enabled, a lost axe or pickaxe head is picked up
before the two held pieces are reattached. Recovery is bounded to twelve
seconds, including time for the flying head to land. If it cannot settle,
Gatherer revalidates the headless tool as missing and makes a replacement-tool
bank trip instead of remaining held until the watchdog restarts it.
A blast-broken tool follows the same observed missing-tool bank path; the
Gatherer does not repair tools or implement a second lost-head handler.
Owned random events revoke gathering work while held. Release revalidates
inventory, equipment and the work area before dispatch; foreign events do not hold.

Incidental uncut gems are power-dropped along with mining products. Tools,
fishing bait and other non-products are kept. If protected items fill the pack
and no selected product can be dropped, the card stops with `inventory-blocked`
rather than gathering against a full inventory. Clear space and **Start** again.

Fishing requires the selected method's tool and bait before gathering. A missing
required supply parks the running card while it waits for evidence. Moving fishing spots are re-acquired by NPC
identity. Depleted resources are not clicked: a live lower-tier resource can
be selected while the higher tier respawns. Wait deadlines use the observed
group's respawn bound, capped at eight minutes since gameplay progress, and do
not slide on unchanged observations or Pause/Resume. Auto widening shares that
gameplay cap across depleted groups rather than restarting it at each group.
A recreated card starts with a fresh wait baseline rather than immediately
treating the wait as expired.

When gathering becomes idle, the content-derived stall window permits one
retry before reselection. Each fresh product or XP gain resets that window;
an earlier gain cannot keep a later idle attempt alive. Confirmed yield and
XP totals remain intact across the retry.

Auto searches outward in sliced 32-tile rings, up to 128 tiles from the Start
anchor, and temporarily skips exhausted groups until their respawn bound.
Four unexpired skipped groups produce `widen-limit`; exhausted search produces
`resource-unavailable`. These terminal search failures stop the run;
an explicit Start begins a fresh search at the current position.

`location` defaults to `Start`, unchanged for existing schema-4 settings.
Choose `Site` to pick a content-derived named camp for the selected resources
or fishing method. The site list follows the active selection; an old or
incompatible saved site stays visible with its reason but cannot be picked
and refuses Start. Entering Site mode saves before a place is picked; an empty
site refuses Start until a named place is selected. In the TUI, Space cycles
eligible choices and Enter opens
a choice list; lists with more than 16 choices support search. The panel
combo has the same eligibility and search threshold. Search matches site
names and ids; Esc cancels without changing the selection.

The lower Desert Mining Camp site requires The Tourist Trap complete and all
three slave-kit pieces worn. It supports Power mode only. Bank-mode Start
rejects this site with the reason stored in its `banking_unavailable` field.
The bot cannot remove the kit to pass the camp's exit, so it has no return
route to a bank.

Site chooses an accessible placement of a selected resource nearest the
camp's resource centroid. That retained anchor survives Pause/Resume; changing
the site requires a fresh Start. The work area remains `anchor ± radius`,
not the camp's entire box. Site does not widen on exhaustion. `Custom` keeps
free tile and radius entry, including underground locations that have no named
surface site. Banking with `Nearest` picks the nearest routable eligible bank;
Return uses a resource/observation-stand Area arrival at radius 1, even when
the bank is inside the configured gathering radius.
Unloaded loc resources retain loc-aware Reach arrival and their `loc_id`,
including the refresh to the live loc's operable stands when it loads. Only
unloaded fishing NPC observation stands use Area arrival; live NPC operations
own their own approach. Large fishing movement envelopes remain eligible for
Return and observation beyond the first eight cells. The eight-approach
budget still bounds unsuccessful surveys; exhausting it is not absence proof.
Gas, ents and whirlpools are identified by generated IDs and trigger reselection
or a walk away, not another gathering click on the hazard. Pause/Resume preserves
an unfinished escape walk. A temporary hold defers actions and resumes on release
without requiring a new Start.

Level-up chat pages are continued individually. An observed change of chat
root completes only the previous page; the new page requires its own Continue.
An unchanged page still fails after eight ticks rather than waiting indefinitely.

The compiled Gatherer card schema is version 4.
`disposition` defaults to `Bank`; `Power` drops selected gathering products,
while `Bank` returns to the selected bank and deposits every carried item
except coins, the method's tools, configured supplies and unbankable items.
It also makes a trip when no inventory slot is free. Power mode can still
take a supply-only trip.
`bank` defaults to `Nearest`. A named bank chosen by the user is required: always use that bank,
and refuse if it is unavailable or unroutable instead of substituting another.
Zanaris requires observed Lost City completion. Mage Arena requires wilderness
permission. The unsupported `Closest` mode is not offered.
Ordinary banks use packed stand access. Declared teller banks use the same
live NPC/dialogue opener as `Bank.openNpcAccess`, including multi-page chat;
an open modal without a loaded item table is not a successful native open.
A bank without packed stand or declared NPC access fails closed with its name.
Native counted withdrawals use the same session-fenced host amount-dialog
continuation as compatibility scripts; dispatch alone never confirms a transfer.
Named bank deposits press one content `Deposit All` operation on that exact
bank-side row (id, slot and component), never a same-named noted or unnoted
copy, rather than sending an operation for each occupied slot. Every other
positive carried item, including incidental items, is a deposit target unless
engine content forbids banking it. Gatherer keeps those unbankable items,
along with coins, method tools and configured supplies. Each kept unbankable
item type is named once per run in the info log. Observed inventory changes,
not accepted dispatch alone, still settle the transfer.

Supply targets are upper bounds, not a requirement that the bank contain the
entire refill. Each withdrawal targets the lesser of the configured count and
the combined held and loaded-bank stock. A usable partial refill continues
gathering; `supply-missing` means a required tool, bait, configured food or a
complete reserve cast is unavailable. An optional coin top-up never gates a
trip. A shop purchase does need enough coins for its quoted quantity.
Available withdrawals settle before another unavailable supply is reported.
Transfer failures use `bank-deposit-failed` or `bank-withdraw-failed`,
not a missing-supply or full-inventory label. Gatherer deposits succeed only
after inventory confirms that no eligible deposit candidates remain.

When unbankable items remain, the deposit must leave the pack below its normal
full threshold. It need not free another slot when a tool-fetch or supply-only
trip already has space. A pack that remains full stops Gatherer with
`bank-deposit-failed` and the explicit unbankable-item reason. Supply withdrawals
that fill the pack instead stop it with `inventory-blocked` before it returns
to gather. Quester's explicit deposit plans still refuse unbankable items.

Real Strange boxes replicate every 150 ticks until 28 boxes exist. Stacked
boxes split into freed slots every 16 ticks. The content timers are in
`content/scripts/macro events/scripts/general/macro_event_strange_box.rs2:25-73,319-321`.
With event handling disabled, if no supply withdrawals fill the pack first,
unsolved boxes eventually fill it and Gatherer stops with the unbankable-item
reason.

A bank trip is admitted from the account's bank memory (see Quester queue and
provisioning). The pack and worn pages decide whether a trip is due; the memory
decides what the trip will find. A bank never seen is learned by walking to it,
and a shortage predicted only by the saved hint still earns one verifying trip.
Only a bank seen open this login can prove that a required supply is absent.
With no admitted shop source, that shortage parks in place with
`supply-missing`, without a walk. At the open bank the live rows are planned afresh and win over
the memory. A lower usable tool tier uses that item's selected-cache name for
its withdrawal, even when the trip was admitted before the bank was known.
A wielded tool counts as carried, and so does a worn required item;
consumed bait counts only from the pack.

The `bank_seen` status field states where that bank information came from
and its age when the status was last updated: `Session, 12 min ago, n rows`,
`Hint (saved), 3 days ago, n rows`, or `unknown` before an observation.
If the observation time cannot be compared with the current time, only the
origin and row count are shown. A full pack is deposited before a missing
supply is reported at the open bank. A usable axe or pickaxe already in the
pack is equipped without a bank trip when its wield requirements are met;
fishing tools remain carried.

`buyTools` defaults to `true`. It admits shops only for the selected method's
gathering tools and bait, not food, runes or optional coin top-ups. Gatherer
uses a usable held, worn or session-banked tool before it considers a purchase.
It does not buy an upgrade to replace a usable tool. When none is owned,
shared acquisition chooses the best tier that the skill permits, a reachable
vendor stocks, and the run budget can afford. A plan that wears the tool also
requires the account to meet its wield requirement. Axes have no Woodcutting
use gate. Shop choice uses the nearest reachable keeper for the chosen tier.
Route permissions and access gates still apply. An undecided route search does
not prove that a keeper is unreachable. The content price rule determines the
coin reserve, capped by coins in the pack and observed bank. A usable partial
refill can still continue gathering. A `no-vendor` refusal names the best tier
found and the condition that failed. Coin, route and stock refusals retain
their specific codes.

Supply refusals keep the slot `Running` with native phase `Blocked` and no
terminal failure. `block_reason` names the refused need and the evidence
**when blocked**. These seven codes park: `supply-missing`, `too-few-coins`,
`vendor-unreachable`, `vendor-pick-undecided`, `no-vendor`, `no-stock` and
`no-space`. Gatherer closes an open bank, then waits without repeated walks,
bank opens or planner calls. Fresh pack, worn or session-bank evidence can
resolve the original need; a saved bank hint alone cannot. A usable held
tool can wake a wielded need with one wear action and no bank trip.
`no-stock` can also wake at its observed-tick revisit time, and `no-space`
when enough slots are free. Resume or a relevant supply-setting change
allows one new plan. Relog retains the park. Pause and Stop still work.
Only gameplay recovery waits: scheduler, transport and session checks stay
active. The panel, terminal and fleet show the parked reason and bank origin.

`tickMethod` is one restart-required setting for Woodcutting, Mining and
Fishing. It defaults to `Off`; the other value is `Knife`. `Knife` prepares
one selected-cache Knife and normal Logs: held targets 1 and 3, with at least
one of each needed for the technique. Both item IDs are protected from
deposits and product disposal. Preparation does not decide whether the
selected method or observed tool can use the technique.

An unknown bank admits the existing trip to learn its stock. A known bank
without a usable knife-and-log kit does not cause a trip or `supply-missing`
for that optional kit; ordinary gathering can continue. At an open bank,
available stock tops up the kit only when both minimums can be met.
The built-in Gatherer can use the kit in revision 289. External scripts do not
get an unseen-button request from this setting. Shared server-ordered script
authoring remains a separate capability.

The Knife technique shortens supported mining, fishing and oak-or-higher
woodcutting cycles to three ticks when its inputs land on schedule. The Knife
is offered for oak and higher trees; normal trees use the ordinary cadence. A
rune pickaxe has no gain, and karambwan fishing has no usable action-delay
variable; those methods gather normally.
The kit needs a members world, one knife and at least one normal log in the
pack. A members-only refusal turns the technique off for the run. Eating
uses the existing checked eat operation and pauses one technique cycle.

A continuing cycle sends four user-event packets: knife on log, Make 1,
movement intent and the resource click. An ending fishing cycle sends two
packets to arm, then a checked movement-and-click pair two edges later.
The ideal schedule sends 33.33% more user-event packets per second than the
human-attainable schedule. Late or refused inputs can require one checked
fallback click; the host's packet receipts are not server acknowledgements.
A normal-rock success can delay the player through the next tick. The server
refuses a batch it handles during that delay; `tick_delayed` counts the
observed delayed cycles, not refused packets.
A confirmed depleting cycle keeps its idle timing while targets change. A live
loc replacement can arm from the current tile only when that tile is an exact
loc-operation stand. When the loc needs an approach walk, the runner completes
that walk before it re-adopts the parked cycle.

A built-in fishing arm requires a generator-proven ordinary spot type on
its click tick. Whirlpool, Big fish and unknown types are not armed. The
remaining transform race within that server tick is accepted, as for an
ordinary Gatherer click; the guardian still owns event handling. Other
server-ordered callers keep the stricter transform-closure rule.

Status shows `tick_method` (`Off`, `Knife`, or `Knife (off: reason)`),
`tick_cycle` (last verified or unobserved interval, or -1), and run counters
`tick_verified`, `tick_unobserved`, `tick_slips`, `tick_lost`, `tick_delayed`,
`tick_paused`, `tick_fallbacks`, `tick_fallback_failed` and `tick_events`.
The event counter sums actual host dispatch receipts plus two user events
per accepted checked technique click. It does not claim server acceptance.

`baitTarget` defaults to 100 (range 1–10,000). Only a selected fishing method
that consumes bait uses it: zero held bait makes a trip due, and the next bank
trip tops it up to the target. `food` is an optional selected-cache item name;
`foodTarget` defaults to 0 (range 0–28); with a configured food name, a nonzero
target makes a trip due only when no food is held. `eatBelow` defaults to 0
(meaning half the observed maximum HP, rounded up; a nonzero setting is an
explicit 1–99 HP threshold). At a boundary the card eats configured food only
when it is held and current HP is at or below that threshold. Food is protected
from deposits and product disposal.

`coinTarget` defaults to 0 (range 0–2,000,000,000). Coins top up to that
target during another bank trip but a coin deficit never starts a trip.
`reserveTeleport` defaults to `Off`; its options are the selected cache's
available teleport spells. An enabled spell requires `reserveCasts` of at
least 1 (maximum 1,000). A reserve refill becomes due only when the held runes
cannot pay for one cast; once due, the whole selected rune-cost batch is
planned to the configured cast count. Stocking those runes does not enable
teleport walking: `allowTeleports` remains a separate opt-in. Unread bank
contents are pending, not empty; missing stock is reported only after a loaded
bank observation. `deathPolicy` defaults to `Recover`; `Stop` ends the run
as blocked on death. Review the recovery setting before starting again.
`maxDeaths` defaults to 2; the third death stops the run as blocked.

Recovery observes restored HP in the Lumbridge respawn square (no region change
is required), waits three ticks, re-observes kept supplies, uses the existing
bank trip if needed, verifies equipment and requires an arrived return walk.
Only a fresh product **and** XP gain increments `recoveries`. `recovery_step`
reports 1–5 for the pending sequence, 6 while proving yield and 0 when idle.
A second death before recovery and a completed disposal blocks with `died-again`.
A refused return stops recovery. Supply shortages instead keep the recovery
parked until its original need can be served. Watchdog recreation and reconnect
retain the live recovery step and chat watermark, so old deaths cannot
re-latch and gap deaths are still detected. Missing respawn evidence is
`respawn-not-observed`. Self-defence is not offered.
Skill, resource and location changes remain pending until the slot restarts.
Bank and supply settings apply at a pending boundary, never midway through a
bank batch.

### Quiet quest-journal painting

Host-owned quest-journal reads (the native Quester and the Rust journal machine
used by Load cards) have a quiet-paint lease. It arms before the quest-row click
and ends after the server's closed modal/text pair is observed. One client
skip-paint flag hides the main modal while retaining the pre-read side panel
and tab chrome; packets, input actions, widgets and server state are unchanged.
The existing last-framebuffer freeze during `scene_state == 1` is unchanged.
Stop, cancellation, error, disconnect/work-generation reset, or a ten-second
wall-clock safety fuse restores ordinary painting even without an eligible
script tick. Pause and hold do not freeze that wall-clock fuse. The inactive
path does no capture, widget scan, backup copy, extra clock read or bridge lock.

The Windows `host-play` live journal fixture's `journal-paint-proof` feature
records every completed CPU/GPU paint with producer-attached root/flag metadata.
Its restoration and close acknowledgments require paints newer than the
corresponding request. The fixture resolves the close control from the live
component bounds and lets a real paint build its hover menu before clicking.
If an ordinary read close was already accepted at Stop, the unowned control
reopen crosses the server's deferred-close tick before sending its button.
These capture and input steps are fixture-only; native journal policy is
unchanged.

### File Load and catalog cards

- **Load** registers a picker card tagged **File** from an absolute/relative
  path (`~/.274bot/js-scripts.json` remembers `{name, path}`). Same path
  overwrites; different paths stay distinct even when stems match.
- Compiled registry cards are also in Browse: Gatherer (Gathering), Quester
   (Quests), and, in builds with the JS runtime, Sherlock, grouped under **Treasure Trails**
   and tagged **Compiled**. Sherlock is available only in builds with the JS runtime.
   Sherlock was meant to be native. In practice it became a port of the compatibility
   clue machine, so it needs the JS runtime build until the native clue rewrite replaces
   that machine. Sherlock itself never creates a V8 isolate. Sherlock's schema version 1
   carries the walk-permission opt-ins (`allow_teleports`, `allow_wilderness`,
   `allow_danger_zones`, `allow_prereq_dialogue`, `allow_quest_start`).
   These differ from unavailable metadata or an unsupported saved schema.
   Compiled names remain reserved. Native v2 scripts use the
   typed declarations in `crates/script-js/host-js/index.d.ts`
   ([js-api-v2.md](js-api-v2.md)).
- Catalog cards are **Catalog** source: static parse of
  `src/bot/scripts/index.ts` (no V8 at registration). Browse fills both
  panel and TUI pickers.
- Load's rs2b0t compatibility v1 surface exposes `Area` from `@rs2b0t/api`
  and `geometry/Area.js`. Rectangles include both x/z bounds and use the first
  tile's level; circles include tiles whose squared x/z distance is at most
  the radius squared, on the center's level. `contains` checks those bounds
  and returns false when `tile.level` is missing or not a number. Circular
  areas retain the supplied center object, so later changes to its coordinates
  or level affect membership and random tile generation. Rectangular random
  tiles are sampled uniformly from the inclusive bounds; circles reject outside
  candidates for up to 64 tries, then use the center. `getRandomTile` returns a
  `Tile`.
- Isolate scripts cannot use browser timer APIs (`setTimeout`, `setInterval`,
  `clearTimeout`, or `clearInterval`); calls throw a catchable error. Use
  `Execution.delayTicks` for game-time waits.
- Isolate is its own OS thread; a non-yielding execution has a **600 ms
  runaway horizon** measured from that execution's own start; **64 MB V8 heap
  cap** (`heap_limits(0, 64 MiB)`). A confirmed watchdog, Pause-deadline, or
  session-reset cut is logged and recreates the script runtime (still paused
  after an operator Pause). Three cuts within five minutes stop the script
  with an error instead of restarting forever. The isolate starts small and
  grows with the live set — not 64 MB reserved per card. Over the heap cap,
  the isolate is terminated. Extra RSS (OS thread, deno/rustyscript, code
  space) sits on top of JS heap and is **unmeasured** at the 50-slot wall —
  `rss_ladder` is Null/draw-off clients, not Started JS.

Hunt Fight and Hold use the same native protection picker and Prayer
level/points gates as Combat. Each mode handles its outstanding reply before
inserting a protect click; that click's acknowledgement resumes the saved mode
effect, not its previous request. An unobserved toggle is retried after three
game ticks, without re-clicking while pending. Dragonfire inputs use the worn
selected Dragonfire shield and a confirmed antifire sip (fresh consume chat
plus a selected-dose decrease), expiring after 600 game ticks. Combat tables
are cached for the isolate's selected content; a build failure logs an
actionable protection error and fails the awaited Hunt run rather than silently
disabling protection.

### Persistence

`~/.274bot/js-scripts.json` (the Load list) and `~/.274bot/rs2b0t-path` (the
catalog root) decide which files the host later reads and runs, so restore
treats them as untrusted input:

- Both are written atomically with mode `0o600` and read with
  `vault::read_private_file`: a file that is not a regular file, is over its
  bound, belongs to another user (root is accepted) or is writable by its group
  or by others is **refused**; a file others can only read (written before the
  `0o600` writer) is tightened to `0o600` and read
  ([vault.md](vault.md#state-files-beside-the-vault)). On Unix a filesystem
  that reports every file `0o777` is therefore refused too. Windows has no such
  mode to check and no ACL is inspected: the directory's inherited ACL is the
  only protection there.
- A refused `js-scripts.json` restores nothing, is reported on stderr (and in
  the panel log), and nothing is saved over it until the operator fixes or
  removes it: **Load** then reports that it could not save instead of replacing
  the file. A refused `rs2b0t-path` counts as no catalog root and is reported
  once; choosing the catalog again writes a fresh file.
- Paths are stored absolute and `..`-free (a relative Load path is resolved
  against the working directory when it is loaded). Restore skips, and lists as
  a load failure (“not restored: …”), an entry whose path is relative, has
  `..`, or names something that is not a regular file or is over 8 MiB; a
  missing file is dropped quietly as before. Each source is opened once
  (without blocking) and its shape and size are checked on that open file, so a
  swap after the check cannot substitute a FIFO or an endless file. Script
  sources themselves are not permission-checked: they live wherever the
  operator keeps them.

### Content-addressed transpile cache

Origin bytes (TS or JS) are hashed with **SHA-256**. Hits under
`~/.274bot/js-cache/host-compile-v1/{js,ts}/{entry,sibling}/objects/<hex>.js`
skip compilation; misses transpile `.ts` (plain `.js` is stored verbatim) and
update that directory's `manifest.json`. An entry object holds the script with
its `manifest` (or compat `hostCapabilities`) declaration replaced by a `;` and
spaces; a sibling object keeps every export. Files left in the older
`js-cache/objects/` folder are never used. Reload that sees unchanged origin
bytes reports nothing changed and does not re-transpile.
Sibling/import dependencies participate in the prepared-card fingerprint
used by manual reload.

### Per-profile assignment and settings

A successful **Start** persists `ProfileSettings.script_assignment` (source,
path/name identity, optional `unavailable` reason) and merges
`script_settings` for that card identity into the vault profile. Focus
restore prefers a pending Browse selection, then the saved assignment.
Parameters **Edit** writes the focused profile’s bag (typed editors honour
`showIf` / `group`; File Load parses compat v1 `SETTINGS` or native `manifest.settings` with no V8)
and persists it under that card identity. Values a script reads only at
**Start** take effect on the next Start. Live edits push into a matching
**running or paused** isolate without restart (next relevant tick path) —
there is no separate settings API beyond the panel/TUI editors and the
vault bag.

Missing catalog/file sources stay visible with `unavailable` rather than
silently dropping the assignment.

A JavaScript Load script checks its `loadout` setting at Start. A blank or null
setting selects the first saved loadout. If no saved loadout exists, the script
uses its own defaults. A named value must match exactly one saved loadout after
trimming and ignoring ASCII case. An unknown or ambiguous name refuses Start
and lists the matching and available loadouts. Quester Path loadouts keep
their exact-name lookup.

Native settings use the same per-account map, under `compiled_identity_key`,
with envelopes `{"schema_version":N,"values":{...}}` (N is the card's schema
version: 3 for Quester, 5 for Gatherer, 1 for Sherlock); JS bags are unchanged.
A card also reads the older versions it lists in `reads_schema_versions`: their
values load unchanged, and a setting they lack takes its default. Gatherer
reads 0.2.8's schema 4 this way (schema 5 added `buyTools`). The next save
stamps the current version.
Missing entries use current defaults; legacy empty native entries mean schema
1. Malformed or unknown versions remain unavailable and are never overwritten
with defaults. Merge precedence remains defaults → account overrides → explicit
inject, plus profile-global settings unless explicitly injected.

Native edits decode to a card-owned type off-pump **before** staging a durable
write. A failed validation/save changes neither the effective run nor durable
settings. Delivery after persistence is fenced to the exact account
incarnation/run/session, and reports Applied, PendingBoundary, RestartRequired,
Unchanged, Stale or rejection separately from the save. Pending-boundary
acknowledgements must name the latest revision; restart-required drafts never
become effective just because they were saved.
Discarding a prepared card configuration contains card-owned destructor panics,
including late worker results and stale UI deliveries.

Only native parameter edits compose over an unvalidated draft; assignments,
Start-Ready commits and Loaded-card edits use the durable-staged profile.
A valid preparation rebases its own card's settings onto that latest row;
an accepted marked copy that assigns an unassigned bot carries that assignment
in the same transaction. Settings-only edits do not replace a concurrent
assignment. Unrelated writes do not supersede preparation; a newer settings
edit for the same card or profile removal does supersede it.
Profile-form credentials and partner fields persist independently of native
preparation. Their live bag prepares only after a successful save; Stop or a
replacement Start makes delivery Stale without cancelling that save.
Unrelated profile writes do not make a live partner delivery stale.

Native Apply to all uses the same coordinator as loaded cards. Its confirmation
and result identify excluded per-account fields for each target. Full copy
preserves target-specific pairing fields, including absent and explicitly empty
values; a single-field request for an excluded field is refused before a write.
Sherlock validates the profile-global clue partner but does not add a duel
family to its existing solver.

## Operator controls

Browse / Start / Pause / Stop / Load are wired in both operator panels
(`panel-play` script chrome and `tui-play` script pane) over the same
`host_play::Play` dispatch. Both surfaces expose Reload and the TUI Script
tab also exposes Start fleet / Stop fleet; the native panel additionally
exposes Refresh catalog and the fleet toolbar's Start / Stop (in the
MultiBox rail, the side panel's fleet section and the Fleet window)
described below.

| Control | Behavior |
| --- | --- |
| **Browse…** | Pick a compiled or loaded/catalog card for the focused profile (pending until Start). |
| **Load** | Open a file picker; register/transpile a File card. Disabled while a script is active on the focus. |
| **Reload** | Hash current card origin (+ siblings). Unchanged → “Nothing changed; nothing to reload”. Changed with no running/paused owners → apply. Changed with owners → **Confirm** / **Cancel reload**: running bots that still match the warned generation **restart**; named **paused** bots are **Stopped** (not left half-reloaded). |
| **Start / Pause / Resume / Stop** | Focused profile only. Per-bot Stop also cancels a Start that is still waiting. Start refuses a File card whose file is gone (`missing file: <name>`) instead of running the copy loaded before the delete; every bulk Start (the fleet toolbar's Start, Start fleet) refuses it the same way. |
| The fleet toolbar's **Start** / **Stop** (panel: rail, side panel fleet section, Fleet window) and **Start fleet / Stop fleet** (TUI Script tab `T` / `E`) | Bulk script controls, separate from **Log in / Log out**. They run the fleet plan: the marked profiles, or with nothing marked the loaded bots the filter shows after a confirmation, with one result line (see [tui.md](tui.md) and [panel.md](panel.md)). Every bulk Start (one shared command for panel and TUI) skips already running/paused/stopping members and starts the rest one after another over the next frames, not all in one frame. Its result counts each bot once as started, queued, skipped or failed, lists failures before skips, and reads as pending while a bot still waits or sets up. Every skipped or failed bot also gets a line in its own log. Waiting rows show `queued k/n`. Start with a heading card starts that card on every target. Stop reports waiting bots as `cancelled` and cancels their Starts. A member removed, re-assigned, or operator-logged-out while waiting does not start stale work. |
| **Refresh catalog** | Re-scan `$RS2B0T` / catalog root. Unchanged scan → “Nothing changed.” Changed with owners → confirm; same restart/stop policy as manual reload. |

While a settings-copy confirmation waits for **Apply** or **Cancel**, all new
script Starts share one host dispatch hold, including focused and per-profile
Starts, bulk Starts, restarts and scenario `StartScript`. Direct Starts report
the affected bot and the waiting-copy reason. Already queued Starts keep their
FIFO places rather than failing or disappearing, and scenario Starts stay
pending without failing their witness. Applying or cancelling releases the
hold; queued operator Starts then read the resolved settings. Marked Apply can
assign an unassigned marked bot, but that assignment and its accepted settings
commit together only after native preparation succeeds.

Script paint (`ScriptPaint`) draws over the Game chatbox in the panel and
replaces the chat pane in the TUI (`p` toggles back to the game ring).

**Pause/Resume and Stop on a script's paint.** `ScriptRunner.paintControls(p)`
(the standard helper rs2b0t catalogue scripts call at the end of `onPaint`)
advertises two paint buttons with fixed host ids, `__rs2b0t.pause` and
`__rs2b0t.stop`, through the ordinary `p.buttons` API. It adds no text rows and
no JS pause logic. The operator front ends own these two buttons: the first
reads **Pause** while the run is starting or running and **Resume** while it is
paused, and the second reads **Stop**. The label follows the run's lifecycle
state, so a paused script still offers Resume on its retained frame without
painting again. Activating one issues the same Pause, Resume or Stop command as
the toolbar, for the profile and run the frame was drawn for. A click that
arrives after the focus moved to another profile, after the run ended or was
replaced, or after the run's state changed (a second Pause, a second Stop) is
refused and controls nothing. These two ids never reach the script's
`p.buttons` click result. Ordinary script buttons keep their one-shot click,
and a click while the script is paused is still dropped. Native cards do not
get these controls; the native paint builder has no buttons.

**Live gold example:** `panel-play --live script_bone_burier` (and its TUI
twin) can start the real `$RS2B0T` BoneBurier card on a unique minted
account when the catalog and engine are present — a supported-path proof,
not catalog-wide qualification. `scenario::ScenarioSettings.start_script`
names the card; the host fills the catalog and dispatches
`script_start_load` at live boot.

External raw-TypeScript smoke for the suite runner is a separate
`external_watch` / `--external-ts` path ([../dev/e2e-suite.md](../dev/e2e-suite.md));
ordinary operator Load is the File/catalog flow above.

## Host input versus native observations

`ScriptCtx` is the host pump's input to `SlotScript`, not a compiled card's
authoring context. Cards receive `NativeTick` and its borrowed `SnapshotView`.
Inventory, bank and quest observations carry readiness and an `EvidenceStamp`;
unavailable is not an observed empty list. A closed main modal is an observed
root of `-1` only on an ingame frame. Snapshot views do not clone the world or
grant a send-side driver.
A bank-side backpack is posted only while the bank's side modal root is up
(`modals().side`, sent to compatibility scripts as `side_modal_id`): an open
main bank whose side root is still down has no side observation, even with an
empty list, while a raised root with no rows is a posted empty pack.

## Native combat prayer ownership

Combat waits for one complete observation of all 15 prayer overlay varps before
emitting any prayer toggle. Missing rows are unknown, not inactive prayers.
Prayers already on in that observation belong to the user: Combat preserves
them during the fight and at wind-down, and does not replace a user's offensive
tier with a stronger one.

Protection is the exception because the game permits only one protect at a
time. An accepted Combat switch relinquishes the displaced prayer. If Combat
raises that style again later, it owns the new activation and clears it when
the fight ends. It never restores a displaced protect. Planned, pending and
refused clicks do not change ownership.

Quester and Sherlock carry the accepted-raise cleanup obligation across a
cancelled fight or Pause and clear only those prayers before continuing.
Scoped cleanup waits for missing owned prayer rows rather than treating them
as off. Accepted dispatches are included even when cancellation occurs before
Combat's next poll.
Quester and Sherlock retire that obligation when death clears prayers, so a
later Pause or Resume does not turn off prayers the user activates after respawn.
Quester recipe substeps retain that obligation when a combat child completes,
and finish scoped cleanup before settling or starting the next recipe child.
Any Stop ends the fight too, whether the operator stops it or a native run
stops itself on a terminal block. Before revoking and dropping the native card,
the slot transfers its accepted Combat raises to the host. The ordinary host
pump pays only those owed off-clicks with WalkGuard's bounded,
observation-settled retirement rule; a new run waits for that cleanup instead
of adopting the raised prayers as its baseline. User prayers remain untouched.
Cancellation still revokes the fight's action authority; the retirement
off-clicks belong to the host, not that revoked owner. A completed fight does
not trigger another clear merely because user prayers remain on. Explicit
`Prayer.clear` retains its broad all-prayers meaning.
A Load script's `api.combat` session follows the same rules, protection
exception included: it turns off only prayers it raised, and a protection it
raised may already have switched off a user's protection, which it does not
restore. It clears its own raises before settling a fight cancelled by Pause,
reconnect or manual movement — at any point after admission, including before
Combat begins — retires them on death, and hands them to the host on any Stop
([js-api-v2.md](js-api-v2.md) "Combat sessions").

## Nav vs scripts

WalkTo stays the panel **WalkTo** button + traveller. Script walk requests use
the host's shared `nav_planner::router::find` and the slot pump's
`nav_executor::Traveller::follow`; `SlotStatus.walk_{x,z,level}` mirrors the
armed destination and clears on arrival. Find runs off-pump; follow steps on
the slot pump under the existing admission fence. Typed native walks correlate
host outcomes with their run, action and request owners. Inherited walk options
resolve against the current global grants and the instance's committed script
permissions, captured at Start and when a settings revision becomes effective.
Either may allow the walk, while a walk-local `false` forbids it even when a global or
per-script setting allows it. Native script settings (**Script prefs** in the
panel, **Params** in the TUI) default off and use `allow_teleports`,
`allow_wilderness` and `allow_danger_zones` (Gatherer exposes camelCase ids).
Path `walk` steps accept these three optional booleans and
`allow_prereq_dialogue` and `allow_quest_start`. An omitted field inherits.
`true` allows that permission for the step. `false` forbids it for the step,
even when a global or script grant allows it.
Native script walking never exposes bank fetch.

Two more global grants cover prerequisite steps: **Allow dialogue steps on
walks** (`allow_prereq_dialogue`) and **Allow starting quests on walks**
(`allow_quest_start`). Both default on, including on a first run; an
unreadable or malformed preferences file denies them until the next save.
They compose like the other grants: the global switch or the script's own
grant allows the step, and only a per-request Forbid narrows it.

The panel Nav config and TUI settings share these global permissions in
the saved preferences. Teleports and wilderness apply to manual and Rust-native
walks. Danger routing has three levels: **Never**, **When survivable**, and
**Always** (the default global override). The middle level stores
`allow_danger_zones=false` and `survivable_routing=true`. Reading a saved
middle pair keeps it selected and does not rewrite the saved value. **Always**
wins if both danger bits are true.

With `host_play::NET_AVAILABLE` false, **When survivable** behaves exactly
like **Never** for every script, walk and crossing combination. It uses the
runtime safety net only when that net is available. With Never, a script walk
crosses danger zones only when the script requests it, and the 1% death bound
is enforced on that walk. Walks with no request keep the router's result,
including origin-inside escapes and endpoint completion, with assessments
informational only.
The map danger control remains an explicit grant for this walk only. Native scripts cannot use BankBudget, even when
global bank fetch is enabled. Native bank selection ranks walking routes
without teleports; the walk to the chosen bank may still use granted teleports.
Compat v1 uses Proceed through derived danger zones, with assessment logged
only and no eating/protection/net. Explicit avoids, the frozen catalog,
automatic jail rule, other route gates and existing banking remain hard.
All shared preference reads and writes, including the TUI log pane, go
through the process local-state service's preferences domain, which since
T5.3 lives in the state database `~/.274bot/state/state.sqlite3` (SQLite in
WAL mode, one writer thread per process, no lock waits: the
`panel-ui.json.lock` guard and the database lock are taken without waiting
and a busy save is retried until its 5-second deadline). One save is one
database commit: every member it changes or removes lands together, or none
does. Both frontends refresh a shared durable walk-permission projection for
danger controls and inherited script rows (re-checked at most once a second),
and manual admission reads it again; until the database is open, and while it
is refused, every grant is closed. A first start imports the whole
`panel-ui.json` once (members this build does not know, a `schema_version`
among them, are kept) and keeps it as `panel-ui.json.migrated`. An absent
file defaults to **Always**. Stored danger settings remain unchanged. A saved
`allow_danger_zones=false` remains **Never** unless
`survivable_routing=true` selects **When survivable**. If an older file lacks
`survivable_routing`, that bit defaults to false; `allow_danger_zones` still
selects **Never** or **Always**. A file that is not a JSON object is kept as
`panel-ui.json.corrupt-<time>` and defaults start, with a warning and an
audit line. A file that is too large, holds a duplicate field, holds a member
that cannot be a preference row (a name with a `.`, outside `[A-Za-z0-9_-]` or
longer than 128 bytes, or a value too long even member by member), or that its
owner or mode makes unsafe is refused, never partly imported, and every grant
stays closed. A peer frontend's change therefore updates both the warning and
the next walk's options.
Danger grants permit a fallback crossing, not a shorter dangerous route:
the router always tries the filtered safe pass first. Released Cook's
Assistant mill walks inherit teleport permission, as their frozen callers do.

Path `cross` names the danger zones a walk asks to cross; it is independent of
`guard: "protect"`, which controls hold-mode protection. A named crossing may
be used with or without that guard. A non-empty `cross` is the script's
request for danger permission on that walk: the walk may cross any zone, and
the list has no length limit. The global Danger routing level `Always` gives
the same permission to every walk with no request.

Host walking returns the estimate through the same admission seam for native,
v2 and manual callers. The decision is `permitted = global override || script
request`. The global level `Always`, a script's card setting, a walk-local
Allow and a non-empty `cross` all permit the walk. With the global override
(or compat v1, which counts as the override) the walk is Proceed and the bound
is informational. With only a script request the walk is enforced Avoid: the
1% death bound applies to its route, judged on the route and not on zone names.
Every permitted native crossing arms the walk's food guard; a compat v1 walk
gets none. A walk-local Forbid has no danger effect. Hard
teleport/wilderness/avoid/quest authority is never broadened.

`WalkReceipt` retains `assessment: Option<Arc<RouteAssessment>>`, typed
`refusal`, and optional passive `escape` data. `Refused` and `Aborted` map to
`ActionError::Blocked(detail)`, never ordinary arrival. Quester/Gatherer keep
their existing parked/blocked handling with the reason; both frontends show
the current or last reason under **Walk risk**.
A native walk refused for its danger zones names them and how to allow the
crossing: `blocked by danger zones: <zones>; to allow it, set Danger routing to
Always in Nav config, or allow danger zones for this script in Script prefs`.
`NativeActions::assess_walk(request, cx)` is compute-only: its independent
correlated `AssessReceipt` includes the assessment and route ticks, spends no
walk/event budget, arms no route or guard, and may run during a live escape.
It can be requested without a foreground action handle; its run-owned
compute authority does not replace or revoke the foreground walk or interaction.
Taking it, replacing it or revoking the script run invalidates the old request.
It is not exposed as a new JS API in the survivable-routing change.

The survivable-routing change has no trustworthy live poison observer. A fresh entering crossing's
assessment can therefore be `Unknown(Poison)`, not a claim of survivability.
While activation is held, this does not change default/inherited admission.
An explicit Forbid still applies survivable-routing assessment refusal, while an explicit Allow
may proceed with its honest Unknown assessment. A refused route cannot take its
own first hop to clear uncertainty, and waiting alone does not clear it.
Zero entering crossings are always admitted, even under unknown/player attackers,
unattributed hits, missing facts or input overflow. Leaving a zone the origin is
engaged in (inside its active acquisition area) is not entry; walking into a
zone from inside only its pursuit envelope is, and so is re-entry after
exiting. A failed assessment (for example `Unknown(Overflow)`) is refused by
every enforcing non-Proceed admission. The same rules hold at publication.
Recovery evidence becomes usable only with the live poison observer.
An assessment does not fetch supplies or execute an escape.

The guard holds protection without attacking or flicking. It uses Combat's eat
line, choosing the largest ordinary food that fits the HP deficit (or the
smallest available heal if none fits) and respecting the observed food eat
clock. A sent Eat remains pending for a six-tick observation window so its
count drop or HP rise can arrive independently of that clock. At or below the
emergency line, an available Eat takes priority over protection; otherwise
protection is proposed first. Message-delay food keeps its input lock. A
Prayer-level shortfall, or zero points with no prayer potion,
produces one non-terminal `WalkEventKind::Unprotectable` warning for that
style and cause. The native owner consumes it with
`NativeActions::take_walk_event`; the walk keeps following and any other held
protection remains managed. Quester shows the cause under **Walk protection**,
for example “Prayer 40 needed for Protect from Missiles”, without parking or
retrying the step.
The guard owns only a protect it raised during this walk. A protect already on
when the walk begins, or raised by another owner, is not turned off at the end.
Only one protect can be active: switching from a pre-existing user protect to
the guard's protect deactivates the old style in the game. The guard clears only
its own new style at the end; it never restores the user's old style.
A late on observation beyond the three-tick admission window is not adopted
as guard-owned, even while the walk is still active.

Arrival, Stop, Pause, cancellation, owner revocation and manual takeover retire
the guard but preserve its conditional off-click on the host. An in-flight
enable or switch has three ticks from successful send admission to be observed
on. If a switch expires while the previous guard-owned style is still observed
on, cleanup retires that old style instead; a user-owned style is never a
fallback, and an observed real switch is never reversed. Otherwise the host
logs and drops the unobserved-enable debt without a click.
For an already-observed owned protect, the bounded cleanup attempt window
starts at the first cleanup pump, not the guard's last evaluation before a
hold. It receives an off-click, and the debt remains until observed off. If
it stays on, the host retries once after three ticks and drops the debt after
three more ticks if the retry has not been observed off. Timed drops are
logged, including unavailable varps and refused off-clicks.
An already-off protect receives no toggle. Later walks and bank work resume
after at most the first three-tick window, even while cleanup is watched; a
new guard cannot raise protection until that old cleanup ends.

Cleanup reads the current snapshot, not another owner's not-yet-observed
same-frame prayer write. Such writes are not an atomic handoff: a simultaneous
combat prayer switch can still conflict with cleanup before its varps arrive.
Once the switch is observed, the old protect's off state settles the debt
without another click. Relog and death discard the obligation because the
server resets temporary prayer state. The manual WalkTo arm installs no guard.

Manual game movement or a TUI Manual step takes ownership before either follow
pump. A matching native walk returns a normal `WalkReceipt` with
`WalkEnd::UserInput` (“cancelled by user input”) and no blocked reason. The host
invalidates the cancelled operation's route, pending plans, bank work and carry;
late results and automatic walking requests queued before takeover cannot re-arm
it. Live walking families inherit one intent baseline through route-less scene,
door, recovery and follow-up phases, so those phases stop too. The interrupted
walking composer's next sustain/log callback or stored completion cannot run
ahead of the takeover check.

Gatherer and Quester publish `manual-movement` as blocked and stop their runs;
Quester does not advance its current step or charge an attempt or failure streak.
Compat walking calls settle false without
internal retries, hunt callers do not re-walk, and ReturnToAnchor settles its void
call without starting an approach leg. Pause → manual movement → Resume and
reconnect hold → manual movement → relog both preserve the carried compat walk:
the same post-hold rebaseline refreshes its intent from the first Running
observation. Movement during either hold is not a takeover of the idle carry.
A click after Resume, even before the isolate processes that command, instead
cancels the carry with one `UserInput` receipt for the original request. A click
after a completed route does not replace its terminal receipt; retained request
metadata is only for deduplication. An independent active WalkArm still yields.
Other slots are unaffected. A fresh top-level decision is admitted only after it
observes the takeover snapshot. If an in-flight tick sees the atomic takeover
notice before that snapshot, a new walking operation keeps the tick's observed
baseline and settles false during admission or its next machine step, rather than
waiting on a request the host's dispatch fence rejected. Stop/Start clears the prior
run's cancellation outcome and delivery guard.

A Load script's live `api.gather` or `api.combat` session and a built-in
script's live native action are owned work even with no walk in flight.
Manual movement reaches these owners through `note_manual_walk_takeover`
(`SlotScript::manual_input_owner`). A Gatherer API session gathering in place
blocks `manual-movement`; Combat's promise settles `aborted` with reason
`user-input` after its scoped prayer clear. Browse-started native cards also
receive takeover while a native action is live. With Pause off, other in-place
native families can continue unless they handle takeover, as Quester fights
do.

The owner-pause preference is `nav.pause_script_on_manual_walk_abort`,
displayed as “Pause script on manual movement,” and defaults to ON. With it
ON, manual movement pauses the running script behind an active walk, native
action, or API session. It also pauses any running Load script, including an
rs2b0t script, even without owned work. A built-in script between actions does
not pause unless it still owns a walk. OFF still cancels walks and API
sessions without pausing the script. Compat walking settles `false`, while
v2 can inspect its correlated `walk_outcome_cancel_reason: 'user-input'` and
make its own decision. The setting does not forbid a fresh script-issued walk
after the takeover is observed.

User-owned viewport and minimap clicks, qualifying world-menu actions, and
TUI Manual steps count as movement intent, even without displacement.
World-menu Examine and Cancel selections and script-generated input do not.
See [Nav](nav.md) for other exclusions and the known detector residue.

This differs from movement during work that was already operator-paused or
reconnect-carried: that idle carry is excluded from cancellation and retains
its existing Resume behavior. Conversely, after an active walk is cancelled,
explicit Resume may permit a native script to make a fresh decision, but the
old cancelled request, host carry, queued work, and watchdog recovery never
replay automatically.

## Catalog walking and recovery (compat v1)

The rs2b0t walk and reach helpers are Rust step machines; the shim passes
arguments and awaits one completion.

For a positive-radius tile walk, if the requested tile is walkable and
standable, the host tries it first. If no route reaches it, the host tries
the ordinary arrival-valid in-radius approach endpoints in their existing
order; the radius still governs arrival. A blocked or occupied target uses
those approach endpoints directly.

- **`Traversal.walkResilient`** runs the frozen ladder: baked walk, scene
  step (`sceneRadius`, default `radius + 1`), door-or-step unstick, backoff,
  and after three no-progress passes a verify probe (one route preview from
  here, 30 s). A probe with no route, or the same end as the last probe,
  ends the walk as unreachable; a fresh one resets the passes. Teleports
  follow `useTeleportCatalog` / `policy.useTeleports` (an explicit false
  wins; unset is off) and `policy.distanceBeforeTeleport` (the route span
  must reach it). A settled blocked route end returns true. `maxBudget` is
  accepted: it bounds frozen's PathFinder, and the host router searches
  every walk and the probe to its own 4,000,000-node bound, never less.
  `avoidZones` accepts up to 16 rectangles or the known catalog ids
  `white-wolf-mountain` and `draynor-jail-guards`; unknown ids, invalid
  rectangles or too many entries are refused by the host. `crossZones`
  names danger zones the walk asks to cross. A non-empty list is the
  script's request for danger permission on this walk and its verify
  probe: the walk may then cross any danger zone, with no limit on the
  list length, and the survival check stays on. The global Danger routing
  setting `Always` gives the same permission to every walk. Unknown names
  or an unavailable zone catalog are refused. `bankItemCounts` is not an
  input (the host bank fetch reads the bank).
- **`Traversal.walkTo`** is one Rust walk: radius 2 and 300 s by default,
  the same teleport, `avoidZones` and `crossZones` rules as
  `walkResilient`, `maxExpansions` accepted as `maxBudget` is, and the
  card's `Sustain` hook once a tick while it walks. A random event ends it
  false and stops its route. Walking off Karamja without the 30-coin fare
  (the navigator names only the fare as missing), it earns the fare at
  Luthas's plantation and walks once more. Teleport id lists, ship or
  shortcut exclusion, `pathFollow` and `forceRepath` fail with `not impl`.
- **`WalkExecutor.probeDest(dest, maxExpansions)`** checks for a route from
  the current tile to an integer destination with the default policy (no
  teleports or bank fetch; wilderness is allowed) and a 30 s request bound.
  `level` defaults to 0. `maxExpansions` must be a positive safe integer for
  compatibility, but cannot lower the host's full route-search budget.
  Invalid input returns `{ ok: false, terminal: null }`.
- The host owns a script's active route. Operator Pause ends the follow
  and keeps the route as carried state, as a reconnect does; the first
  dispatch after Resume sends it once more under its own request id,
  whichever script code asked for it (walks, reach, the hunt steppers, a
  bank open's booth walk, raw v2 requests, `walkNearestBank` while it is
  still choosing). Nothing is re-sent when the script run changed, the
  walk was cancelled (manual movement, an `AbortWalk`, a failed walk machine,
  Stop, or the script stopping itself), the player already stands within the walk's
  arrival radius, or a newer walk request replaces it; a bank trip planned
  for the walk is planned again from the current pack. A late copy of the
  request the host already follows is not sent twice. A request queued
  but not yet dispatched when Pause lands goes out once, as queued. A
  watchdog recovery walk interrupted by Pause is re-armed on Resume.
  Scene clicks (`WalkTo`, `DirectNavigator`) are not host routes and are
  not carried.
- **`createReturnToAnchorTask`:** `validate` is beyond the bot's leash plus
  slack. `execute` does nothing inside the arrive disk, walks a resilient leg
  first when farther than `longRangeTiles`, opens `obstacles` on the way
  with `walkOpening`, else walks once; `timeoutMs` defaults to 90 s.
- **`DirectNavigator.walk`** clamps the click to 48 tiles, clicks on the
  player's plane and returns false with no player tile or a target outside
  the loaded scene. **`walkTo`** re-checks every two ticks and re-clicks
  after 2400 ms or when the player did not move.
- **`Reach.npcDialog`** walks with the resilient ladder (close-in radius 3,
  stand radius 1, 4 attempts) and answers `unreachable` when that ladder
  proves the tile unreachable. The talk runs up to eight rounds: it opens or
  closes a door in front of an NPC the scene cannot reach, clears the door
  after "I can't reach that" (no door is `unreachable`), and talks again one
  tick after an unanswered round. A door approach is itself a resilient walk
  (radius 1, 3 attempts, 30 s). A random-event interrupt or a newer reach
  stops the walk the reach armed.
- **`RecoveryHints`** outlive a watchdog restart: the restarted script's
  `takeAnchor()` returns the anchor the stalled run latched; an unused hint
  clears once the new `onStart` succeeds.

## Game messages (compat v1)

Posted type 0 host chat lines and public `record(text)` calls enter one history.
The history retains at most 64 original `{ seq, text }` objects per script context.
Its sequence increases for each record, including repeated text, even after older records leave the history.

`mark()` returns the current history sequence. `since(mark)` returns original
history objects whose sequence exceeds `mark`, oldest first. Each call creates
a new result array, not new message objects. `sawSince(mark, pattern)` searches
the same history. `firstSince(mark, pattern)` returns its first matching original
object. Pattern matching resets `lastIndex` before each test.

`recent(limit)` returns original history objects newest first, with a default
limit of eight. `reset()` clears history and resets its sequence to zero.
It does not replay previously ingested host lines. Session resets also clear
the host-ingestion cursor. Omitted chat pages do not add duplicate records.
Host ingestion excludes nonzero message types. The posted rows do not identify
their source packet, so ingestion cannot distinguish local type 0 notices
(such as examine text) from `MESSAGE_GAME` lines. Frozen rs2b0t records only
type 0 lines received through `MESSAGE_GAME`. This is a remaining ingestion
limit, not a full match of the frozen host's recording gate.

## Bank item ops (compat v1)

`Bank` transfers are Rust families on the shared transfer kernel
(`crates/script/src/bank/ops.rs`); the shim passes the caller's arguments and
awaits the frozen return. One transfer runs at a time: a second start while
`withdraw*`, `withdrawLoad`, `close`, a deposit loop or `withdrawTo` is in
flight settles false (a deposit loop does nothing).

- **`Bank.deposit(name, op = 'Deposit-1')`** presses that label on the first
  bank-side row with the name, by id, slot and component, and answers whether
  it pressed. A row without the label presses nothing; it is never an All.
- **`depositAllMatching` / `depositInventory` / `depositAllExcept`** press
  each matching row's All op by id and wait for that id to leave the pack.
  If a transfer does not settle, its timeout requires at least eight fresh
  game updates (observed ticks) and 4.8 seconds of active time, whichever
  takes longer. A deposit may make one second transfer attempt after a no-op
  click, with the same timeout bound. A side row is clicked only while its
  item remains in the current pack. The loop ends when no matching pack items
  remain or a click's wait expires; if a current pack candidate has no
  matching posted side row, the loop waits up to 1.2 s and then fails rather
  than reporting success with items still held. `depositAllExcept(names)`
  keeps every id whose display name is kept, noted or not. A nameless row is
  still an item the matcher decides.
- **`Bank.withdrawLoad(name)`** presses the row's Withdraw-All and answers
  true once more pack slots are used, the pack is full or that row emptied.
  If the transfer does not settle, its timeout requires at least eight fresh
  game updates (observed ticks) and 4.8 seconds of active time, whichever
  takes longer; a row without All is withdrawn as `withdrawX` of the free
  slots. A full pack is true with no press.
- **`Bank.close(timeoutMs)`** is true at once on a shut bank. Otherwise one
  Close is true only when the bank is shut, its old side root is released
  and the bank session generation moved on, within `timeoutMs` (4 s when
  omitted). A reopened or logged-out session is false.

`Bank.items()` and `reader.bankItems()` return a read-only snapshot. The
outer array, item rows, and nested `ops` arrays are frozen. Repeated reads in
one bank session and item generation reuse the same array identity; a new
session or posted item generation produces a new array. A closed bank returns
a frozen empty list.

NativeApi v2 scripts can use `withdraw-x` with the number of free inventory
slots, or compatibility `Bank.withdrawLoad(name)`.

## Entity wrappers and queries (compat v1)

`Npcs`, `Locs`, `Players` and `GroundItems` select and rank from the decoded
Rust scene. Native filters do not read the mutable public snapshot arrays.
The adapter pairs each category with its original row objects after the whole
snapshot materializes successfully. Omitted delta pages keep their last pair.
A failed materialization cannot publish new native facts to those queries.

Wrappers retain the original public `snap` object. Their getters observe edits
to that object, as the compatibility API requires. Such edits do not change
production selection, built-in filters, nearest ranking, validity or targeting.
`EntityQuery.fromSnapshots` remains caller-driven and preserves supplier,
wrapper, predicate, getter, public-override and thrown-value behavior.
Interactions keep the existing selected-identity checks and host queue.

`GroundItem.interact` and `Input.takeObj` preserve the selected item ID.
The host requires that exact ID at the requested tile and plane before dispatch.
A supplied name is diagnostic when an ID is present. A missing selected ID
sends nothing, even when another item at that tile has the same name.
External `obj` interaction requests may omit `id` to retain name-and-tile lookup.

## Hard no

No dummy tick-end opcode. No `Arc<World>` on extras. No bot action API in the
vendored client. No extra JSON host wire.
