# Nav: whole-world routing, transports, and WalkTo

`nav-planner`, `nav-executor`, and `nav-bake` form the navigation stack.
`nav-planner` owns runtime collision, transport data, map views, and routing.
`nav-bake` owns release generation. `nav-executor` owns the pollable route follower. The
follower acts only through the kernel API (`api::interact`,
`api::settle`) and never deep-copies the world.

## Nearest-service search

`api::service_pick::ServiceCandidate` borrows a resolved row's access tiles.
The bank and shop-keeper bindings share the same footprint access rule:
standable tiles outside the footprint, on an open side, with no wall on the
shared edge. A keeper placement is a one-tile footprint with all sides open.
`NavWorld` resolves every pinned keeper placement once when selected-content
facts are bound. All bots share those rows and their inline access rings.

`nearest_service_air` is a test-only ordering oracle over borrowed candidates
with no heap allocation.
Its order is same level, footprint Chebyshev distance, access distance, then
access x and z. Air order is not a route-cost decision.

A routed pick searches **every access tile of every eligible row in one
first-goal search**. It never pages the domain by air distance. Teleports and
bank fetching are disabled. The host uses the same admitted cooperative
cursor and cancellation fences as native bank selection. An established
`NoPath` is distinct from `BudgetExhausted` or `NotSettled`; the latter two
leave reachability undecided. Unknown quest facts close their route edges.

The current native host supplies the same empty avoid-rectangle set as its
bank picks, while preserving wilderness and danger permission bits. A future
owner-supplied avoid set enters the typed service request and the existing
cooperative request's `avoid` input; it needs no second search implementation.
Cooking adds its own resolved facts binding and service kind, not a fork of
the geometry or search.

## Pack bake

## Product staging and local generation

Product builds do not run `nav-bake`. The host stages exactly two files from
`target/local-data/nav/<revision>/`: `274bot.navpack` and `274bot.navflags`.
New bakes embed paint reachability, canlight and the POI catalogue supplement
in the pack. Older packs can still use sibling sidecars. Only debug collision
paint needs the raw flags file.

Generate game data and navigation from your own engine and content checkouts
before a product build. The local builder and release tooling use the same
cross-platform wrapper:

```bash
python tools/local-data/build.py
```

`BOT_NAV_BUILD=skip` stages nothing. `BOT_NAV_REVISION` selects revision 289
by default, or 274 or 377 explicitly. `BOT_NAV_RESOURCE_DIR` selects another staging root.
`NAV_PACK` overrides runtime pack selection only; it does not select build
inputs.

## Direct nav rebake

Use `nav-pack` to rebake navigation after the game data is generated. This
command uses the local revision-289 content and client cache:

```bash
cargo run --locked -p nav-bake --bin nav-pack -- \
  --revision 289 \
  --engine "$GAME_DATA_289_ENGINE" \
  --content "$GAME_DATA_289_CONTENT" \
  --cache "$GAME_DATA_289_ENGINE/data/pack/client" \
  --game-data-dir crates/api/data/game-data \
  --out target/local-data/nav/289/274bot.navpack
```

`--engine` names the selected engine checkout and is required for each bake.

`--cache` supplies the local client-cache directory. Revisions 289 and 377 read
its `config`. Revision 274 reads the server `config` beside that directory.
Nav-pack also reads the generated `<revision>.json`,
`<revision>/quests.json`, and `<revision>/bank_npcs.json` files.
It writes the pack (including optional `REAC`, `LITE` and `POIS` sections) and
the `.navflags` sidecar beside `--out`; no separate reach, canlight or POI
files are emitted. Use `--flags-out` to select another flags path.

Revision 377 requires `--server-loc-dat` naming the selected local engine's
packed `server/loc.dat`. A published client cache need not live below
`data/pack/client`, so the bake does not infer this server path from `--cache`.
The collision decoder applies engine defaults, the server record, the client
record and the active-field postpass in that order.
It does not apply the client's `breakroutefinding` postpass, which clears
collision flags that the server retains.

Use the explicit server table when you rebake revision 377:

```bash
cargo run --locked -p nav-bake --bin nav-pack -- \
  --revision 377 \
  --engine "$GAME_DATA_377_ENGINE" \
  --content "$GAME_DATA_377_CONTENT" \
  --cache "$GAME_DATA_377_ENGINE/data/pack/client" \
  --game-data-dir crates/api/data/game-data \
  --server-loc-dat "$GAME_DATA_377_ENGINE/data/pack/server/loc.dat" \
  --out target/local-data/nav/377/274bot.navpack
```

Revisions 274 and 289 reject `--server-loc-dat` and retain their existing
collision behavior. Product builds only stage the generated local payloads.
They do not read the server table or check source provenance.

Each edge's `members_req` comes from the content handler that edge's op runs,
resolved as the engine does: type `[<op>,<name>]`, then category
`[<op>,_<category>]`, then global `[<op>,_]`. The edge needs a members world
when that handler's leading path (its first statement, followed through
unconditional leading `@label` jumps) is the F2P refusal
`if (map_members = ^false …) { …; return; }`. Members spells come from
`magic_spells.dbrow` `data=members,true`. The bake fails if a free edge's
handler, or any label, choice or queue it may continue into, reads
`map_members`, unless that exact read is a listed non-gate branch or the shared
source interpreter proved that edge's specific crossing path. A members-only
edge must have a leading refusal, a listed members arm (the glider, Zanaris and
Path witnesses bind every final edge field after observable-gate conversion.
Changing the membership flag, disguise, landing, or price changes the witness.
These witnesses are ephemeral bake data. They are not authorization tokens
stored in the pack and do not authenticate the source tree. Product builds
stage local payloads without rebaking them. Re-run nav-pack after a content
change.

The V21 pack (`274V21`) stores whole-world collision and the derived
`TransportGraph` in named sections. All integers are little-endian.

```text
header (16 bytes): b"274V", u8 version = 21, 3 zero bytes, u32 section_count, 4 zero bytes
entry (24 bytes):  id[4], u16 section_version, u16 flags, u64 offset, u64 length
```

The header precedes 1–64 entries. Each ID is unique and uses four uppercase
ASCII letters or digits. Offsets are absolute byte offsets. Only flag bit 0
(`REQUIRED`) is defined. Entries follow file order. Each body starts at the
next 8-byte boundary after the table or previous body. Padding bytes are zero.
The last body ends at EOF. The table stores no payload hash.

| Sections | Contents |
| --- | --- |
| `GEOM`, `WALK`, `BLKD` | Geometry and four collision planes. Each tile uses a `u8` walk-face byte and one `SQ_BLOCKED` bit, in row-major z-then-x order. |
| `REQS`, `EDGE` | Shared requirement sets and edge bodies, with separate ordered transport and teleport rows. |
| `BANK`, `WILD` | Content-derived bank stands and the wilderness-level formula. |
| `ZONE`, `THRT` | Zone kinds, rows, groups, carves and shapes in `ZONE`. Mobile threat masks are in `THRT`. Both sections are required, even when empty. |
| `MWAY`, `RLAB`, `RGRA`, `RPLC`, `RSTD` | Sorted unique multiway keys and the [reachability atlas](../dev/baked-reachability.md#wire-rules). |
| `STAT`, `ACTS` | State variables and action sequences. Packs that include these sections mark them `REQUIRED`. |
| `REAC`, `LITE`, `POIS` | Optional v1 sections containing the previous reachability, canlight, and POI sidecar payload bytes verbatim. Their table entries do not set `REQUIRED`. |

The baker writes the sections in the listed order. All table entries have
section version 1. The reader validates the table before decoding any body. It rejects missing
required sections, unsupported versions of known sections, and unknown sections
with the `REQUIRED` flag. It skips unknown optional bodies. Each known decoder
must consume exactly the listed length. Trailing bytes are an error.

`REQS` starts with a `u16` kind count. Each kind declares a length-prefixed ASCII
name, a `u8` word count (0–8), one `u8` type per word, and a `u8` list type.
A `u32` string count follows, with each UTF-8 string prefixed by its `u16` byte
length. The `u32` term count precedes terms with a `u8` kind index, the declared
32-bit words, and a list if declared. Word type 0 is `i32`. Type 1 is a `u32`
string index. List type 0 is absent. Type 1 is a `u16` count followed by `i32`
values. The final `u32` set count precedes `(u32 first_term, u16 count)` runs
into the term array. Set 0 is empty.

The registered kinds are:

- Two integer words: `skill_min`, `held_min`, `consumes`, `returns`, `varp_min`.
- One integer word: `wildy_max`. No words or list: `members`.
- No words and an integer list: `worn_any`, `worn_all`, `absent_held`, `absent_worn`.
- One string word: `journal_complete`, `quest_complete`.
- Quest and signal string words, then integer bound flags, minimum and maximum:
  `quest_window` and `quest_window_or_complete`.

Kind indexes are local to the section. The reader rejects unknown names and
word or list shapes that do not match the registered name. Held, consumed, and
returned item counts must be positive. Item returns require a consumed item.

`EDGE` starts with a `u16` attribute count and declarations of
`(u8 name_len, ASCII name bytes, u8 word_count)`. An attribute may use 0–6
`i32` words. The reader accepts only registered names and widths. The `u32`
body count precedes bodies with a `u8` kind, `at` and `to` tiles (three `i32`
values each), `i32` loc ID, option and ticks, and a `u8` attribute count.
Each attribute uses a `u8` declaration index followed by its words. A `u32`
count precedes each row array, ordinary transports first and teleports second.
Each row is `(u32 body_index, u32 requirement_set_index)`. The reader expands
the rows in producer order.

`at` is the interaction anchor. `to` is the landing tile. An absent `takeoff`
attribute preserves radius or footprint admission. An exact takeoff must be
on the same valid game plane as `at` and pass standability and footprint checks.
Travellers use that tile, not a nearby substitute. The `approach` attribute
stores width, length, and a rotated four-bit blocked-side mask for Ladder,
Stairs, AgilityShortcut, or SpiritTree edges. Exact takeoffs honor it too.

Each `ZONE` shape row stores a `u16` zone index, a `u8` north extent, and a
row-major `u64` cell mask. The shaped NPC's `r` byte stores its east extent.
The reader rebuilds the zone spatial index and installs `Some(ZoneTable)` even
when its row counts are zero. Legacy grids and synthetic in-memory graphs
can use `zones: None`.

`nav-pack --sections PACK` prints each section's SHA-256 without adding hashes
to the pack. The `.navflags` (`274F`) sidecar holds raw `u32` flags for debug
paint. `REAC`, `LITE` and `POIS` carry the unchanged `274R`, `274L` and `274P`
file formats, respectively, including their own version-2 headers. Bind reads
`LITE`, but no bytes of `REAC` or `POIS`. First paint reads `REAC`; the map
catalogue reads `POIS` on demand. If a section is absent, its reader looks for
the corresponding legacy sibling instead.

Stationary ranged hunters with content `check_vis=lineofsight` retain their
range-derived bounds. The bake carves their permanent occlusion from the spawn.
Nearby movable doors retain their conservative rectangles, in either open or closed state.
Curated group rectangles select and name spawn members, not additional exclusion surfaces.
The Death Plateau scouting ridge is occluded from stationary throwers where it clips their hunt boxes.
Those tiles need no `cross` grant.

Mobile hunters keep their range-derived acquisition bounds.
The bake removes only cells where the hunter cannot acquire a player through its hunt-range and visibility tests.
Acquisition can occur outside the attack mask. The first acquisition tile starts pursuit.
The bake stores a separate attack-position mask for each mobile spawn.
This mask contains reachable attack cells inside the content's target tether, including every script-reachable attack style.
Nonempty masks store only the smallest rectangle containing all their attack cells.
Melee uses cardinal attack reach. Projectile attacks use content range and a clear player-to-NPC ray.
The risk model reads this mask through the pack-bound `ZoneView::threat_contains` facade.
On an entering route, acquisition may precede attack reach. The plan keeps the
acquisition index, but schedules damage and NPC poison only after both conditions
hold. An origin-acquired interval whose attack exposure starts later remains
`Unknown(Overflow)`; enforcing admission refuses that incomplete plan.
Hunter collision considers movable doors from all production area, quest, and general loc configs.
Straight doors remove only their own blocking faces.
Near diagonal, corner, or other non-straight doors, mobile hunters keep conservative acquisition and pursuit rectangles.
Stationary melee hunters retain every cardinal attack neighbour near those doors.
This does not create navigation edges or waive a door's requirements.
If no mask is packed, an unshaped NPC with known risk keeps its conservative spawn-centred pursuit square.
Shaped zones, non-NPC hazards, and unknown risk keep the prior acquisition-area fallback.
Missing bake data never proves a smaller threat area.
The world owns the immutable mask once. Additional bots do not copy it or flood collision.

The NPC's south-west tile floods
from its spawn by the engine's own steps: `StepValidator.canTravel` masks, with
diagonal steps only for size-1 NPCs, as `PathingEntity.takeStep` does. Each step
uses the NPC's own `moverestrict` strategy (`getCollisionStrategy`):
`blocked+normal` steps under LINE_OF_SIGHT, so only projectile-blocking walls
and scenery stop it. That lets the Mort Myre ghasts cross bog that a NORMAL
walker cannot. `blocked` steps only onto blocked ground. `indoors` and
`outdoors` flood as NORMAL, since the bake has no roof flag, so they reach a
superset of the engine's tiles. An unknown `moverestrict` on a hunter fails the
bake. The
flood is bounded by the larger of `wanderrange` and the farthest a valid chase
can carry it (`maxrange` plus the tether reach plus the NPC's size). A
non-wandering NPC stays wherever a chase ended, so it uses the same bound. A
cell stays a member when some flooded NPC tile is within `huntrange` of it and,
for `lineofsight` hunt modes, the player-to-NPC ray is clear.
For mobile hunters, the flood clears only each openable door's wall and projectile faces.
It includes doors placed in either their closed or open state.
Permanent walls near doors remain collision.
White Wolf Mountain's back ridge excludes wolf rows whose terrain cannot reach it.
The mountain's pack wolves and sentries (`vislevel=25`,
hunt mode `cowardly` with `check_nottoostrong=outside_wilderness`) still walk the
ridge. Only a known combat level above 50 deactivates them, and only then is
the land route around the back available; unknown or lower combat is refused
there. Rebake packs to obtain these carves; runtime routing does not require
the raw flags sidecar.

The zero-word `player_relative` attribute marks Ladder or Stairs landings.
This includes supported gangplank Cross edges encoded as Ladder. The body
stores the canonical loc-anchor-derived `to`, so decoding recovers
`player_delta = to - at`. Other kinds cannot use this attribute. Absolute
landings omit it.

`decode` accepts only V21 whole-world packs. Older packs return `BadVersion`.
Rebake them with `nav-pack`.
The `274N` grid decoder (`decode_grid`) stays for old boolean-walk files.

The local producer writes a current pack with optional reachability, canlight
and POI sections, plus the separate raw-flags sidecar, from local engine and
content inputs. Generate game data and navigation with
`python tools/local-data/build.py` before a product build. Tests that need a
real pack must select local payloads. An unreadable or wrong-version pack
returns its ordinary I/O or format error. `NAV_PACK` overrides runtime pack
selection only; it does not select build inputs.


### Staging environment

| Env | Default | Meaning |
| --- | --- | --- |
| `BOT_NAV_BUILD` | `require` | Stage the existing local payloads; `skip` stages nothing |
| `BOT_NAV_REVISION` | `289` | Select the local payload revision (`274` is supported) |
| `BOT_NAV_RESOURCE_DIR` | Cargo profile dir or bundle Resources | Override the product staging root |
| `NAV_PACK` | none | Runtime pack override only |

### Headerless client-cache archives

Headerless Jagex archives are decoded without copying their compressed payload
just to restore a header. The normal decoder uses the engine's 100k block size,
avoiding a 900k libbz2 workspace for each stream. Any block-data error, which
libbz2 also uses for CRC and table corruption, retries once with the larger
hint. This supports larger headerless blocks. Truncated or corrupt streams
still fail, at most after two attempts.

The canonical builder and required environment are documented in
[`selected-data-generation.md`](../dev/selected-data-generation.md). The
`nav-bake` tool reads the generated revision JSON and quest facts through API
pure decoders with embedded game data disabled.
`nav-bake` reads local revision content, the local client-cache config, and
generated game-data files. Missing files, unreadable files, malformed content,
and malformed game-data JSON report ordinary I/O or decode errors. The producer
does not compare source manifests, input fingerprints, cache identities, or
file digests. `required-content-{274,289}.tsv` remains for Quester and semantic
nav-coverage; it does not authenticate bake inputs.

### Payload decoding and lazy paint

The host build stages local payloads. It does not re-bake
them when source files change. Runtime loading does not compare game-data,
content, or cache identities. The pack decoder keeps its bounded input buffer
and fills final collision storage directly. Sidecar decoders keep format,
geometry, length, and structural checks and fill final shared arrays without
whole-file staging or decoded-vector copies.

Paint reach loads lazily into a shared `Arc<[u64]>` when a map or collision
view requests it. Routing and first walks do not load it. Closing the map
releases its consumer lease; reopening shares the process-level decode.
Canlight is decoded during profile preparation, off client tick threads, so
Fire queries can use the shared plane. These payloads carry feature data, not
file-identity bindings.

The TUI `r` layer tints walkable-but-unreached cells from the reach words. It
shows `reach unavailable` when those words are not available.



## Collision (`nav_planner::collision`)

`WorldCollision { origin, width, height, walk: Vec<u8>, blocked: Vec<u64>, flags: Option<Vec<u32>> }` bakes every
mapsquare's `MAP fN` land flags and `LOC` placements into the client's
`CollisionFlag` bitmasks, mirroring the client's `CollisionMap`
`add_wall`/`add_loc` stamping (walls → per-direction `W_*` faces,
centrepiece footprints → `WALK_SCENERY`, active blockwalk ground decor →
`WR_GRND`, doors blocked-when-closed). `walkable(t)` is the blanket
standable check (`WALK_BLOCK_FLAGS | WALK_SCENERY | WR_GRND == 0`); the
**router does not use it** — it uses directional `PL_WALK_*` edge tests
(see below).

## Transports (`nav_planner::transport`)

`TransportGraph { bodies: Box<[EdgeBody]>, rows: Box<[EdgeRow]>, teleport_rows: Box<[EdgeRow]>, reqs: ReqTable, at: TakeoffIndex, wilderness, zones, multiway }`.
`EdgeBody` holds the row-invariant facts, each 8-byte `EdgeRow` names a body
and an interned requirement set, and `TakeoffIndex` maps tiles to runs of
row indexes. `TransportGraphBuilder` is the mutable construction form;
readers borrow an `EdgeRef` through the `EdgeFacts` accessor trait.
`derive_transports(content_root, loc_defs, collision)` parses the 2004 content: `doors/*.loc`
(openable doors), `gates.loc` fence/gate hops, `ladders+stairs/` and
`areas/` rs2 scripts (`p_telejump`/`p_teleport`/`~climb_ladder`,
`movecoord` landings), `skill_magic/` teleports, `skill_agility/`
shortcuts, spirit trees, Shilo↔Brimhaven cart NPC hops, Ardougne
wilderness levers, Al Kharid toll / Shantay **both ways**, essence-mine
wizard **entry and EssenceSession return**, Elkoy maze escorts, Zanaris
shed door with worn Dramen req, slashable webs (knife `oplocu` or worn
slash blade), gnome gliders, and boat NPC + gangplank. A `TransportEdge`
carries `kind` (Door/Ladder/Stairs/Boat/Teleport/AgilityShortcut/Glider/
SpiritTree/Npc), `at`/`to`, `loc_id`, the 1-based menu `option`
(`0` = use first `item_req` on the loc), `ticks`, reusable inventory
`item_req` gates, per-hop `consumed_req`, script-derived `item_returns`,
`worn_req` (**any-of**), `worn_all_req` (**all-of equipped**) and the
content-derived absence gates `forbidden_held` (must not be carried) and
`forbidden_worn` (must not be worn). Only items currently equipped satisfy
`worn_all_req`; carried or banked pieces do not. `BankBudget` neither
supplies nor equips these strict pieces; the Quester loadout handles
equipping. A held `item_req` is never budgeted as spent.

An explicitly selected revision-377 bake also runs `vertical_377.rs`.
It prices the renamed `ladder_1755` from the climb helper's literal delay while
preserving its coordinate-specific landing and relative fallback. That return
connects the Varrock sewer to the otherwise walled-in palace coin alcove.
Renamed `scenery_*` stairs are priced from canonical coordinate-switch
handlers. Each admitted arm must make one fixed jump; only the optional
`p_arrivedelay` contributes an extra tick. This retains Morgan's downstairs
route and explicit middle-stair up/down options without admitting the
dialogue-bearing first option, gates or additional side effects.
Repeated coordinate arms are accepted only when their resolved movement is
identical; conflicting duplicates reject the handler.
The surface entrance is the canonical `manholeclosed` Open followed by
`manholeopen` Climb down. Its edge retains the opened loc ID and the player's
z+6400 landing, at three ticks for the pair. Already-open placements take
two ticks. The producer certifies every opener statement, including the
cover placement, and rejects gates or additional side effects.
Direct absolute climbs, including `trapdoor_9472`, use the strict source
recognizer: presentation, suspension and one fixed move only, with a matching
Climb operation. The ice-dungeon trapdoor lands at `(3007,9549,0)` in three
ticks and has no invented open phase. This supplement does not run for
revision 274, revision 289 or an unspecified revision.

Spell runes and script-deleted fares or passes are consumptive requirements.
Spell teleports have no fixed origin: they live on `TransportGraph::teleports`
unless `FindOptions::allow_teleports`. Wilderness tiles stay out unless
`FindOptions::allow_wilderness`. Both default **off**. Membership is the
packed `TransportGraph::wilderness` table derived at bake; a graph with
no zones (a legacy 274N grid) gates nothing. Packed spell and
jewellery teleports also carry a content-derived wilderness cap; `find`
will not take them from a tile whose packed `wilderness_level` exceeds
that cap. `find` also fail-closes on live `WorldState`.

### Content-proved crossings and dialogue

The producer retains directed Tree Gnome gate and Grand Tree door crossings,
Troll Stronghold stairs, exit and arena doors, Trollheim rocks, the Tai Bwo
Wannai log balance, and the one-way Underground Pass portcullis lever.
Quest windows remain directional: Grand Tree stage 80 bars leaving and stage
90 bars entering. The lever's ungated forced path must cross a real collision
barrier; a condition that moves the player is never discarded as presentation.
Safe searched gate paths retain their modal and tool-selector proofs.
Biohazard gate alternatives preserve direct routes when chemicals are held.

A direct climb may use a content-proved `map_findsquare` landing ring of at
most two tiles. The baked walkable landing is nearest the centre; a far
absolute ladder or stair accepts scattered arrival within four tiles.
This includes the three Ape Atoll cavern ropes, not the monkey-only gate.

Generated `api::crossing_dialogue` rows describe loc operations, conditions,
pages, accepted answers and writes, and whether the same click crosses.
`TravelOptions::crossing_dialogues` shares those rows with the follower.
Every accepted callee path must move; opaque writes invalidate earlier facts.
Unsupported conditions and unproved paths are refused, not guessed.
`WalkRequest::dialogue_prefer` reaches `TravelOptions::crossing_dialogue_prefer`.
One accepted answer needs no preference. Several require a matching preference
fragment or end as `AmbiguousCrossingDialogue`, with answer and write details.
A completed next-click dialogue rearms the loc operation once; no loc-specific
dialogue executor is used.

When a swung door leaf blocks departure, the follower closes that exact leaf
once. Failure retains `DoorLeafCloseDidNotClear` and its detail through expiry.

### Content exclusions at entrances

Some content gates an entrance on travelling light: every id in
`forbidden_held` must be absent from the observed held inventory, and every
id in `forbidden_worn` must be absent from the observed equipment. Carried
or banked copies do not violate a `forbidden_worn` gate. Empty exclusion
lists need no observation; a non-empty list with no observation fails
closed (see below). Presence means a positive count: a zero-count snapshot
row neither satisfies a positive gate nor violates an exclusion, and a
reusable held pair `(id, count)` needs that count carried.

`WorldState::from_snapshot` fills `inventory_ready` from the observed
inventory and `equipment_ready` from the posted equipment (including an
empty set); anything the snapshot has not loaded stays unobserved, and an
edge needing it is never taken. `WorldState::exclusion_failure` names the
first failed exclusion as a typed `EntranceRequirement`: `InventoryNotObserved`
or `EquipmentNotObserved` (both with the entrance `at`) when the observation
cannot establish absence, else `ForbiddenHeld { id, at }` or `ForbiddenWorn
{ id, at }` with the actual item. These are not bank-fetch requirements:
the router never deposits or unequips an item to make an excluded state
acceptable, and a bank trip cannot relax them. The diagnosis arm
(`SearchRequest::EntranceRequirements`) can also name a missing conjunctive
worn piece as `MissingWorn { id, at }`. It ignores only these entrance
requirements, returns the first failure as `SearchOutcome::EntranceRequirements`,
and retains no route. It keeps the router's fixed `NODE_BUDGET` ceiling of
4,000,000 settled nodes, or the caller's smaller bound, to prevent an
unreachable entrance from causing an unbounded flood. Ordinary routes,
bank-fetch probes and item diagnostics keep `worn_all_req` strict.

### Members gating at runtime

Bake-time `members_req` is only half the gate. Every search runs under a
`WorldState` whose `map_members` comes from the bound server profile: an
explicit `--world-members` override wins; otherwise a local profile reads
its engine's `world.json` for the selected revision, and an all-rs2b2t
roster declares members. Anything unresolved routes as F2P, and a walk
that would need a members-only crossing is refused with “This route
requires a members' world”.

The NPC Boat edge models `set_sail`; each eligible gangplank Cross remains a
separate player-relative Ladder edge. Its displacement includes the one-tile
`p_teleport` step and the two-tile `p_telejump` from the updated coordinate.
Only the two Entrana board locs are modeled in this slice. Locs 2081, 2083,
2085, and 2087 are omitted; their handler crosses before printing `board_message`.

Direct ladder/stair ops are also scanned across area and quest scripts.
Unconditional `p_telejump`, `p_teleport`, and the `climb_ladder`
helper can derive fixed `movecoord(coord, dx, dlevel, dz)` landings, including
horizontal offsets such as the Mage Arena bank cellar. Presentation and
literal delays are allowed; branches, dialogs, queues, dynamic destinations,
and additional gameplay side effects are not flattened into ungated edges.
Existing specialized edges retain their requirements and measured prices.
New direct climbs price literal script/helper delays plus the interaction.

Named quest/guild door and secret-wall openers are interpreted from their
RuneScript control flow, requirements, and movement behavior. Crossings derive
from the parsed content; no canonical source-body identity is required.
Engine door, ladder and movement procs, the guild-door, brass-key, gate,
member-gate and glider handlers, and the obstacle handlers below are modelled
by name. The bake uses their known behaviour when the content defines them
exactly once. It does not compare their bodies with copied source.
Conjunctive worn checks become strict `worn_all_req` gates, including exact
primary-slot `inv_getobj` checks; carrying the disguise does not authorize the
crossing. Named doors use a unique completed-journal proof for an untransmitted
quest varp. The entrance proof below can instead use exact selected stage
signals. Hidden bitfields, dialogue choices and unresolved conditions stay
impassable.
General item-on-loc unlocks go through the same certified door interpreter:
an `oplocu` handler that checks the selected item (`last_useitem`) derives a
carried-item requirement on an `option` 0 edge — never a free op — when its
crossing is proven. Loc entrances whose content performs a deterministic
sequence of door crossings and teleports derive one edge per proven
crossing; every live-NPC lookup in the sequence is universally quantified,
so a state alternative that could refuse or land elsewhere rejects the
Quest gating on these entrances is typed `QuestGates`; they carry no raw
`quest_req`/`varp_req` inference or source-family binding. Unguarded,
dialogue-driven or side-effectful handlers that the interpreter cannot prove
stay impassable: these producers cover the entrances content proves, not every
locked door in the world.

The door interpreter distinguishes passability from NPC side effects.
`black_knights_aggro` may precede a crossing when the supported handler
analysis establishes the same crossing. That proc selects Black Knights and
starts their attack; it does not change the crossing condition or player
landing. Unsupported calls and control flow remain outside the derived edge.
Edge rows carry no danger-side-effect field. This exception adds no danger
metadata and does not claim that the crossing is safe.

Paired gate entrances can carry existing `QuestGate::Window` conditions for
unambiguous selected quest signals. Each NPC-state alternative must prove the
same crossing under those conditions. A post-motion scenery loop is accepted
only by the narrow paired-gate proof; an unknown loop still rejects the edge.
The shipyard password dialogue and the Varrock guard-search dialogue are not
skipped. Their unproved trajectories stay impassable. A direct shipyard entry
requires Grand Tree progress at least 80 and Monkey Madness progress above 1;
exit requires only the Grand Tree condition. These conditions do not mean that
both quests must be complete.
A proved paired-gate exit can have no quest or item condition. Its source
membership guard still applies. This exception does not admit an unproved
unguarded entrance.
The direct shipyard arm can close an interface only as its first command,
before any yield. The engine closes modals before it dispatches the loc op;
this second close therefore cannot run a close trigger. A prior command or
yield removes that proof. NPC facing changes do not move the player.

Requirement-gated loc ops also derive deterministic force-walk and exact-move
trajectories, following source proc/label calls, checked arithmetic, placement
coordinates and scalar loc parameters. Each edge retains the actual menu op,
loc anchor, exact operable `takeoff`, and the **final** coordinate after all
sequential movement calls. Script delays and force-walk distance are priced;
temporary loc replacements never become open-door settle tokens. Generic
content tool selectors produce separate carried-tool and strictly-worn-tool
variants with their source skill/use-level gates. The selected tool identity
remains opaque, so priority-dependent tool choices cannot invent a trajectory.
Unknown/random/choice gates, unmodelled writes, invalid motion, and trajectories
without a real requirement are refused. The named obstacle handlers below are
the only exceptions for ungated movement and random failure branches.

The `agility_force_move` primitive shares this machine with exact
movement. Death Plateau's east-side climbing rocks (`death_climbingrocks_top`
and `death_climbingrocks_bottom`, op1 Climb) retain strict worn climbing-boots
gates and final south/north three-tile landings. Carried or spiked boots do
not authorize them. These rocks are east of the quest's scouting destination;
the ridge walk from Tenzing's stile to that destination does not use them.
The content permits wearing climbing boots only after `death_equiproom`
reaches quest completion, so Paths must not require this equipment before
the pre-completion scouting walk.

The obstacle rules use parsed handler control flow and placement rather than a
table of crossing tiles. They derive each exact stand, final landing, delay,
skill condition, and worn-item condition from the handler. Unsupported
statements, invalid motion, and unproved branch outcomes do not produce an
edge. Pack format remains 19.

| Content obstacle | Success condition | Content source |
|---|---|---|
| Death Plateau stile, loc 3730 | None | `quest_death/scripts/quest_death.rs2:103-117` |
| Troll lower rocks, loc 3748 | Agility 15 and `troll_quest >= 10`. South-origin stands at z=3611 also require worn climbing boots 3105. | `quest_troll/scripts/quest_troll.rs2:1-19`; label `quest_upass/scripts/upass_obstacles.rs2:3-31` |
| Troll upper rocks, locs 3790/3791 | Agility 15 | `quest_troll/scripts/quest_troll.rs2:21-72` |
| West Ardougne wall gate, locs 2048/2049 | `biohazard = 16` | `area_ardougne_west/scripts/doors.rs2:15-16,24-54` |
| Watch Tower window, loc 2299 | Agility 18 | `quest_itwatchtower/scripts/quest_itwatchtower.rs2:1-8` |
| Watch Tower ladder, loc 2796, local destination | `itwatchtower < 13` | `quest_itwatchtower/scripts/quest_itwatchtower.rs2:261-266` |
| Witch's House cellar gates, locs 2865/2866 | Worn leather gloves 1059 | `quest_ball/scripts/quest_ball.rs2:33-58` |

The Ardougne label saves the operated leaf's coordinate before four scenery
lookups. Each lookup can change the active loc. The interpreter checks every
presence combination and requires one final landing. It does not treat these
pre-motion writes as arbitrary cosmetic calls.
The existing completed Watch Tower ladder destination stays unchanged.

The rocks encode success paths, not guaranteed crossings. Format 17 has no
failure-risk field. This table records the source risk without changing the wire:

| Handler | Failed content roll | Failure result |
|---|---|---|
| Lower rocks | `stat_random(agility, 160, 300) = false` | The player stays on the origin side and receives 3 damage. |
| Upper `_top` rocks | `stat_random(agility, 170, 253) = false` | The preceding exact move already reaches the destination. The player receives `floor(hitpoints * 5 / 100) + 1` damage. |
| Upper `_bottom` rocks | `stat_random(agility, 170, 253) = false` | A reverse exact move returns the player two tiles to the origin. The player receives the same percentage damage. |

These rules omit only the `stat_random` failure branches of the named rocks
handlers. They do not admit random tests or damage calls in other handlers.
Troll progress and the pre-completion ladder use typed `QuestGate::Window`
conditions, not hidden snapshot varps or completed-quest substitutes.
The ordinary runtime journal provider returns `Unknown` for windows.
The Quester does not currently supply a stage provider with its walk requests.
These window edges therefore wait for runtime stage evidence. The unconditional
stile, skill-only upper rocks and window climb, worn-glove gates, and proven
completed-Biohazard gate can operate with current runtime evidence.

Kharazi jungle crossings retain the first successful roll's minimum delay:
3 game ticks for bushes and 5 for trees
(`quest_legends/scripts/jungle_tree.rs2:61-69,115-118`).
The parsed handler control flow determines admission. These costs do not
include failed Woodcutting or depletion rolls.


Footprint-backed loc transports use the same face/wall predicate as live
`api::query::loc_approach` interactions. Their rotated rectangle and blocked
approach sides are held in `TransportGraph::approaches`, aligned with ordinary
edges. The transport index includes each standable, operable takeoff rather
than only the loc anchor; forward routing, backward reach proofs, follower
approach selection and approach settlement share that geometry. A 2×2 stair
may legitimately be operable two tiles from its anchor, while a neighbouring
tile separated by a wall is not. This does not make occupied goals standable:
route to an operable adjacent stand for scenery such as the spinning wheel.
The shared sparse transport index reserves spare hash-table capacity when it is
rebuilt, keeping negative neighbour probes cheap without per-query allocation.

Straight wall doors join the loc's own tile (`at`) and the adjacent tile
along its placement angle. Opening removes the closed wall between those
two tiles; the reverse crossing lands back on `at`, not on a second tile
behind the loc. Both landings must be standable, so this reconnects enclosed
shop floors without jumping over scenery or snapping a standable origin.
The follower requires crossing the wall before completing a hop, including
arrival on `at` for the reverse. That holds for the exact arrival production
walks use (`close_enough` 0). With a looser `close_enough`, a corner tile on
the approach side of the loc's row or column can count as crossed before the
door opens, so callers must not relax it for door hops. Diagonal doors keep
their separate content-derived geometry.

The corrected straight-door geometry adds no door-specific wire fields.
Re-run `nav-pack` after content changes. Product builds do not rebake packs.

### Quest-stage gates (`nav_planner::quest_gates`)

An edge that a quest stage opens carries `quest_gates: Option<QuestGates>`:
typed quest gates for a completed quest, a closed `StageWindow` over a
progress signal (`[n,n]` for one stage, `[None,n]` for "up to n"), or
`WindowOrComplete` (either that window or proved completion). The pack
uses quest-gate tags 0, 1 and 2 respectively, without a source-family digest.
Only resolved progress evidence decides a gate. The caller attaches an immutable `EvidenceProvider` snapshot
and its causal freshness floor to `WorldState`. An opaque snapshot varp or an
unqualified green row is not stage evidence.

The producer starts a progress variable's legal upper bound at quest completion
and extends it only from that variable's actual writers. An unsupported writer
leaves the domain unknown. Other constants with the quest's name prefix, such as
Underground Pass's `ibanmulti` bit indices, do not widen the progress bound.
The same writer index and guarded call analysis derive variables that may
change after completion. Their quest colour is not stage authority. When no
stage domain is proved, a content varp comparison stays a typed `StageWindow`,
not a `Complete` substitute. A fresh progress observation for the selected
revision must decide it; colour alone leaves it `Unknown`.
Completion and above-completion trajectories retain separate windows when
their raw-value conditions differ. NPC presence is still universally checked
within each trajectory, so an observed exact completion value can preserve a
valid exit without granting it to unknown or later progress.

World-probe preservation checks use a known, bounded server-only progress
domain independently of quest-colour authority, as journal checks do. Every
authored range and reachable writer must still stay inside that domain.
Legal post-completion writes, such as Priest in Peril's 60 to 61, do not
invalidate an otherwise checked domain.


`WorldState::quest_gates(edge)` is three-valued. `True` (every value still
possible lies inside every window) alone lets `find`/`find_with` take the edge.
`False` (disjoint) and `Unknown` (no, stale or other-family evidence, or values
straddling a bound) never do, however much the edge would save. After a strict
search fails, `router::find_unresolved_quest_gates` searches again crossing
only `Unknown` gates and returns the ones its route needs, as values — the
caller reads those journals, refreshes its provider and searches again. It
returns `Ok(None)` when no evidence could help (for example a disproven window)
and `Err(QuestFamilyMismatch)` for evidence from another quest family. The
routing searches evaluate gates without allocating; only the failure diagnosis
collects them.

Strict routing and the diagnosis arms share one inlined predicate for the
fixed requirements (membership, skills, completed quests and varps).
Relaxing carry/wear or an `Unknown` stage gate never relaxes those fixed
requirements; the hot-path inlining changes neither gate order nor routes.

Route selection is not permission to send later. `TravelOptions::quest_evidence`
borrows the evidence for the active route. The traveller checks a gated
transport leg at entry and again on each approach poll, including the poll
after the approach walk settles and before its interaction. Once the
interaction is sent the crossing is not rechecked. Only `True` permits
continuation; missing, disproven, stale or undecided evidence ends the leg as
`TravelOutcome::EvidenceUnproven { at, leg, verdict, unresolved }` without a
transport send. `verdict` is `False` or `Unknown`; `unresolved` names the gates
the evidence leaves `Unknown` (every gate without evidence), so a caller can
acquire it and retry. Ungated legs need no provider.
Ordinary quest-list evidence is shared with the Quester.
`QuestListEvidenceProvider::from_snapshot` copies compact evidence from a frame
using the prepared `QuestCatalog` for the selected supported client revision
and the `SnapshotView`. It does not compare family digests or file identities.
For `QuestGate::Complete`, `Complete` reads `True` and `NotStarted`/`InProgress`
read `False`. A `StageWindow` can use colour only when the catalog proves an
authoritative, bounded, non-transmitted signal with no possible
post-completion writer. Other rows leave the window `Unknown`. The provider
never infers a server-only progress value from an opaque snapshot varp.

The two diagnoses see across each other. When the BankBudget diagnosis
(`find_missing_item_reqs`, which ignores only carry/wear gates) finds no route,
it searches once more also crossing `Unknown` stage gates, and
`find_unresolved_quest_gates` likewise falls back to also ignoring carry/wear
gates. Each still reports only its own kind, so a door that needs a carried
rope and an undecided stage names the rope in one and the stage window in the
other; neither hides behind the other's gate. A `False` gate closes both.

A relaxed diagnosis ignores carry and wear gates, so every variant of one
crossing costs the same. The baker emits variants when content opens a
crossing several ways. For a Legends jungle tree, variants cover either
Radimus notes item, an axe carried or worn, and a machete carried or wielded.
The diagnosis chooses the variant with the fewest unmet carry and wear facts.
The lowest edge index breaks a tie.

Two cooperative scans inspect each crossing's edge table: first the best
variant, then its carried or worn twin. Each edge costs one work unit without
allocation. The slice deadline and cancellation apply between edges.
When a chosen worn-any requirement ties with its carried form, the diagnosis
reports `MissingReq::CarryOrWearAny`: "carry or wear one of ...".
The borrowed form uses `MissingRequirements::carried_also_satisfies`, while its
view remains `WearAny`. A requirement accepted only worn stays `WearAny`:
"wear one of ...".

The generated quest family retains its schema and fact rows. API decoders
report unsupported schemas and malformed structure as ordinary data errors.
The pack contains typed quest gates, not a quest-family digest. The standard
bake reads the selected revision's generated `quests` facts before it derives
content entrances. It does not bind their source digest into the graph.
Supported quest-complete predicates become canonical
`QuestGate::Complete` requirements; an intermediate or exact hidden quest
stage is not inferred from completion. When a quest comparison has no
authoritative stage domain, the completed branch keeps its `Complete` gate only
if a green quest-list row proves that the varp reached completion: the
generated row is colour-authoritative, or the content's own colour rule
(`send_quest_progress_colour`, green when `progress >= complete`) has exactly
one row for that varp. The account's journal decides at run time. Otherwise
the comparison stays unknown. This applies to every such varp, transmitted
or not.

### Prerequisite crossing steps

Ordinary walks can repair the generated holy-barrier and Mort Myre gates
through the native Quester runner. Global and script dialogue/quest-start
grants are additive; only a request-level prohibition narrows them. The
runner records witnessed effects, passes and refusals for the current run,
and resumes the original walk without changing its target or options.

`api::prereq_steps::CrossingId` identifies the loc, menu option, transport
kind, loc anchor `at`, exact directed interaction stand `takeoff`, and final
landing `to`. `at` is always the same loc anchor as `TransportEdge.at`; it
is never replaced by a player position. Two directions of one loc have
distinct identities. The holy barrier also has distinct entries for its two
legal stands on opposite sides of its blocked anchor.

Conditional edges for the same physical directed crossing share one
`CrossingId`. The export retains every distinct requirement array in
`quest_gate_alternatives`: any alternative can admit the crossing, but all
requirements within that alternative must hold. An empty array is an
unconditional alternative. Fully identical edge records collapse only in the
export and are listed separately in `identical_edge_groups` with their source
paths; exporting never changes the pack.

Generate the schema-3 projection from the local 289 pack, not an authored
coordinate table. The exporter loads the pack and its `navflags` sidecar,
groups alternatives over ordinary and teleport edges, and records standability
and transport admission for each takeoff. `tools/local-data/build.py` exports
this projection and supplies it to stage 2 through
`GAME_DATA_289_PREREQ_CROSSINGS`; the JSON has `schema`, `crossings`, and
`identical_edge_groups`. Catalog schema 3 retains the required takeoff.
The probe walks to that exact legal stand, then clicks the exact loc anchor.
It never walks onto a blocked anchor or substitutes an arbitrary nearby tile.
Loc interaction reach remains the engine's shape-, rotation-, footprint-
and wall-aware rule; a route endpoint alone does not prove operability.

Probes require the host's current collision reach view; an unverified target
does not grant permission to click. Compatibility handovers keep their request
identity, selected revision and continuation in one cold allocation.
Unrelated API seats reserve only a pointer. Native reissues retain the
original destination and policy, but bind a fresh evidence stamp rather than
keeping the expired request stamp in every ordinary walk.

The same catalog can declare a journal evidence source instead of a world
interaction. The runner reads that page through the native journal owner:
one quest-row click, a fresh title-checked page, one close, and an observed
close. Journal rules require every exact `all` line and exclude every `none`
line. No match or multiple matches leave the gate closed. A failed journal
read also blocks the walk. The session remembers only the proved signal range
and its verified preservation range. Content-derived Grand Tree and Biohazard
rules can establish or disprove route windows, including `WindowOrComplete`.
After either outcome, the walk replans against the refreshed page's evidence
stamp. If the plan requests the same journal again, its refusal ends the walk
instead of repeating a read that cannot establish the gate.

Bank selection uses the same owner after a strict `NoPath`, with a narrower
diagnostic policy. `GateRelaxation::UnknownOnly` keeps proven-false gates closed.
Its request-owned establishment set contains only journal-supported windows,
not world-interaction repairs. `EstablishableFalse` preserves the existing walk
diagnostic policy. Neither diagnostic admits an executable route.
The bank request retains its original grants and arguments through reissue.
After a session change, it retires the old journal owner and revalidates selection
through the existing global reissue budget. The new session can read the same
row again without spending another distinct-row slot. Each journal run keeps
its two-read bound.
The five-second bank-selection window bounds host computation from queue entry,
not a wait for a journal page or another game outcome. If it ends during
journal diagnosis, the strict `NoPath` detail or completed `NeedsStep` survives.
A refused opening prerequisite resumes the existing no-selection fallback.
It does not turn the false result and PeriodicBank backoff into an exception.

A logical walk can resolve at most three distinct prerequisite rows.
Each distinct row permits one reissue of the original walk from fresh evidence.
The reissue cap and visited-row storage use the same row budget.
A journal read can therefore precede both distinct dialogue repairs.
A repeated row in the same session or a fourth distinct source still blocks the walk.
The Talk, probe and observed-tick limits remain unchanged.

The Shield of Arrav page distinguishes completed Phoenix and Black Arm
accounts even though their quest-list row has the same green colour.
Its Phoenix completion text proves `phoenixgang = 10`: the Phoenix section
requires Black Arm to remain unjoined (`blackarmgang_journal.rs2:16`).
Together, its Phoenix text at line 104 and completion text at lines 203-204
therefore prove Phoenix completion, not Black Arm completion.
Its Black Arm completion text proves `phoenixgang < 9`.
The Brimhaven kitchen can therefore
use real membership evidence rather than guessing from that shared row.
The runner reads each prerequisite journal at most twice: one initial read and
one retry. It does not repeat reads on every tick or search.
A `journal modal timeout` permits one retry on the first observed game tick
after the timeout. Each read retains the journal owner's five-tick window.
The run-on button closes modals once before enabling run
(`player_controls.rs2:34-46`). The host keeps its run-on latch until energy
reaches 0 or the session changes (`crates/host/src/lib.rs:1537-1544,1549-1559`). Energy
recovery or a new session allows another press.
The host holds its auto-run press while a script waits for the result of its
own interaction, and the script ends that hold itself. The journal reader holds
it from before its click until it has read the page and seen it close. A
dialogue holds it after each Talk, Continue or answer until it sees the result,
and in the quiet gap after the chat closes. The hold also ends when the
script's own bound for that wait expires and the script records the failure,
when the script stops or is replaced, at a relog, and when a runner cancels
its step after a death. While a modal is open, the modal check holds the
press as before. An interaction that expects no page (for example a walk or an
item action) takes no hold. The host adds no fixed packet-count or post-click
delay. The 274 protocol does not acknowledge client input, so only the script
can know that its click's page has arrived or will not. Each lease advertises
the bound its owner enforces, in that owner's clock. Dialogue Open and
Continue waits use their content deadline in observed game ticks, as do the
end gap and the journal reader's five-tick window (renewed at each phase).
Choice and Main acknowledgements use the script's active clock. Pause, hold
and not-ready stop that clock, so those waits retain their remaining active
time after Resume. Tick-bound waits can expire during a pause.
A queued NPC Talk has no page deadline before host acceptance. Its explicit
`AwaitingDispatch` lease holds the press until acceptance installs the content
deadline. A guardian reissue takes a fresh undispatched lease. Stop, relog,
death cancellation and a session change still release the owner and its lease.
A journal read holds the press for 10 s from its begin, and again for 10 s
from each click it sends (the native reader also from its capture), so its
click never goes out without a live hold, also after a long pause. Its page
stays hidden for at most 10 s from its begin. An expired hold makes the
interaction that it covered stale: the process can stall (a suspended or
sleeping machine) between the owner's step, which queues the click or the
close and renews the hold, and the host's reading of the wall clock in the
same frame. When that reading ends the hold by expiry, the click or close
that is still queued is dropped, never dispatched, and the owner's next poll
finds its read expired and fails it (the native reader: `journal quiet lease
expired`; the compatibility reader: `modal-timeout`), so the script's own
retry and time limits apply. Only the read's own click or close is dropped:
the host finds it by the machine that sent it, so an equal request of another
call (a `Modals.close()` in the same script) still goes out. A click that was
dispatched before the expiry keeps its receipt.
A Dialogue wait has no wall bound. Once a wait has a deadline, the host ends
a hold that is still live one tick after that deadline (the owner checks it
before the host reads the wait in the same frame), and logs that as a failure.
A new send, a re-armed gap or a new journal read has its own key and deadline
state. A renewal that keeps the key and moves the deadline later (the
dialogue's acknowledgement wait renewed as its end gap) is a wait of its own:
if the host had ended the earlier hold, it holds again to the new deadline.
A session boundary is never undone this way.
The journal content opens the page without a delay (`quest_journal.rs2:1-55`).
If the retry fails, the walk blocks with the last failure's detail.
The live kitchen proof receipt records each journal attempt's start and
terminal ticks and failure detail in `journal_attempts`. Its `journal_pages`
and `read_count` describe page acquisitions, not the number of attempted reads.
Later walks in the same run retain the completed Phoenix proof. The Black
Arm range widens conservatively after acquisition, so it never grants
Phoenix membership. Neither this read nor the search starts a quest or
probes a door.

A prerequisite Talk that the engine cancels is not a slow page. When the
engine cannot move the player to the NPC and makes no step, it sends
"I can't reach that!" and clears the interaction (`Player.ts:1292-1295`), so no
page ever opens. The runner ends the Talk wait on that message at once, as a
reach failure (`prereq wait=W5 … end=unreachable`), and not after the wait
bound. It then reads the player's and the NPC's tiles again on a later
observed game tick, walks to the NPC when it is more than two tiles away, and
sends the Talk again. If that re-approach ends while the NPC is not ready to
talk (its walk arrived at a tile the NPC has left, or the approach timed out),
that is also a failed attempt, and the runner approaches again on a later tick.
One conversation makes at most four attempts, so it sends at most four Talks.
The limit is per conversation, not per step: the step's own Talk budget counts
a conversation once, and a later conversation of the same step starts a new
count. After the fourth failed attempt the step fails with `TalkUnreachable`,
which keeps the attempt count, the cause of the last failure (a cancel, or an
approach with its walk's end), its start and end ticks, and the player's and
the NPC's tiles at that failure. The admission
of a Talk is unchanged: the dialogue driver sends it when `NpcView.distance`
is at most two (measured from the player's path head) and the NPC is
reachable. The bound of a Talk that is not
cancelled is unchanged: the row's leash plus two ticks of NPC movement, one
operation tick and two ticks of send allowance, which is 7 for Drezel.
The shared dialogue owner honours at least that row allowance after the host
accepts the Talk, including its last allowed tick. A later generic
engine-trigger deadline still wins. Without a supplied row allowance, the
generic deadline and its expiry boundary stay unchanged. A queued Talk still
has no page deadline until dispatch, and a reissued Talk starts a fresh wait.
After an Arrived re-approach, the prerequisite runner reads that same visible
target and live-reach predicate before the dialogue can retarget. A missing
or unreachable NPC spends the completed attempt. Repeated polls in that tick
cannot start another attempt. Generic dialogue route retries remain separate.

The same page-source mechanism reads the Heroes' Quest journal when the
required `heroquest >= 3` fact is unknown. The Phoenix text about giving
Alfonse the password proves the eligible stage range without starting
dialogue or changing quest progress. This keeps the kitchen available
before Heroes' Quest completion as well as after it.

When Priest in Peril's colour cannot prove the lower mausoleum permissions,
the walker can read its journal before approaching Drezel. The distinctive
essence reward text proves the conservative range `[9,61]`. It covers the
ladder windows `[5,61]` and `[8,61]`, but not holy-barrier value `61`.
The advice conversation still has to establish that final permission.
The proof uses the complete production-writer upper bound `61`, not colour.
Quest completion itself is `60`; Drezel can later write barrier access `61`.

The generator verifies bounded journal complements with the full cited page
handler and every production writer of its signal. It partitions the domain
at guard thresholds rather than enumerating every value. Unknown writers,
unknown guards, missing branches or unsupported statements leave no proof.
Only literal page construction is supported. The existing preservation check
still decides whether the proved range remains usable after the read.

Before adding a journal row, either use a generator check that proves its
stage implication or retain a hand proof with the change's evidence.
The proof must cite handler guards and the exact title and text in the selected
local content. It must show that every matching page implies the claimed signal
range and justify the stored preservation range. Check the nearest
non-qualifying page and other branches that can emit the same text. Keep the
row's exact content citations with that proof. Schema and text validation alone
do not prove a stage range.

Prerequisite-aware walks retain their original request and bounded step state.
On x86_64 Linux and macOS arm64, `Dialogue` measures 520 B and `TalkRun`
measures 912 B. Their ceilings are 528 B and 920 B, each with 8 B headroom.
`CombatRun` measures 1,456 B on Linux, with a 1,464 B ceiling. Its extra 8 B
comes from `first_page_allowance_ticks` inside `FinishConfig.options`.
The shared `CombatPlan` also grows by 8 B per program, not per bot.
A `MakeRun` measures 1,176 B once per running Make step, including its retained
prerequisite walk. Its ceiling is 1,184 B, also with 8 B of headroom.
These are retained type sizes, not process memory or per-bot capacity.
With the typed bank receipt, the native-seat measurement retains 8,848 B on
Linux (source `71082cd12`) and 8,912 B on macOS (source `b8c4d5bf8`).
Those are also the unchanged ceilings, so both have 0 B of headroom.
Preparation owns 2,994 B on Linux and 3,058 B on macOS.
Installation owns 824 B and polling owns 5,030 B on both platforms.
The 64 B platform difference is the retained Darwin mutex, not shared memory.
The existing combat index measures 5,408 B once per process, outside those totals.
Cure adds 176 B of runner state and 80 B of published survival status.
The separate Linux native Gatherer family measure grows from 7,970 B at
`fdf4f839e` through Cure's 8,226 B to 8,234 B with the typed bank receipt.
Its ceiling remains 8,234 B, also with 0 B of headroom.
That family measure excludes its shared seat and delivery buffers.
Do not add these overlapping measurements or infer RSS, Windows storage, or capacity.
No state is boxed to exclude it from a bound.


## Router (`nav_planner::router`)

`find(collision, graph, from, to) -> Result<Route, RouteError>` is Dijkstra
with safe defaults (no wilderness, no any-tile teleports).
`find_with(..., FindOptions { allow_teleports, allow_wilderness, allow_bank_fetch, essence, zones })` opts
those in. Tile steps use the client's directional `PL_WALK_*` masks,
**not** the blanket `walkable()`. Transport take-off is any standable
tile within **`INTERACT_RADIUS` 1** of the edge `at` (adjacent only — a
radius of 3 let cow-pen routes “use” the north-west road gate through a
fence). Any-tile teleports are refused when the takeoff tile's wilderness
level exceeds the edge's packed cap (the content
`~wilderness_level(coord) > N` gate). `Route { legs, dest, ticks }`;
`Leg::Walk { tiles }` runs collapse, `Leg::Transport { edge }` is one per
transport. `RouteError` is `NoPath` or `BudgetExhausted` (a node-expansion
or resource-state cap). `find` is CPU-heavy; run it off-pump (a short-lived
worker) and arm the result.

Host route admission retains its 192 MiB work limit. It reserves bank-plan,
bank-fetch and post-bank custody only when `allow_bank_fetch` is true.
Only first-goal bank planning reserves the excluded-target table. Requests
that cannot enter this transition allocate no table.
Captured request buffers always remain input custody. Missing-carry,
entrance, blocker and quest-gate diagnostics remain charged in both modes.
Candidate capacity stays reserved once as input. The retained cursor or target
buffer consumes that reservation instead of adding a second scratch charge.
Missing-carry result storage starts empty and grows only for actual positive
diagnosis rows, within the existing graph bound. Its allocated capacity remains
charged as retained input on continuation.
Bank buffers use the largest diagnosed requirement count admitted for the
request, capped by the unchanged graph bound. Undo storage and post-bank
inventory and worn reservations use this same count. A later, smaller
diagnosis retains the earlier bound because Hint overlay rows can return.
A new diagnosis ends the current search job before bank buffers grow.
Its production continuation must pass fresh admission or the host refuses
it. Captured bank rows remain a separate dimension. Search budgets,
runtime cursor limits and result bounds do not change.

First-goal zone completion retains the full preferred and fallback targets.
It stores target indices and key offsets in u32 words only when both the
largest target index and aggregate key-offset bound fit; otherwise it uses
usize words. Sorted zone IDs share one flat arena. Both sorts operate in
place, so no duplicate scratch buffer is charged. Admission charges the two
per-target vectors, terminal offset, maximum zone membership and grouped-goal
tile copies; target and settle limits do not change.
Host admission continues to charge its separate candidate-tile buffer and
owned request inputs.

Consumptive hops debit a path's running inventory and credit script-proven
replacement items. Walking nodes share interned balance IDs, without a
per-node inventory allocation. A search tracks at most 64 resource IDs and
4096 balances; exceeding either bound fails with `BudgetExhausted`. A
conservative supply proof keeps the original tile-only search when resources
cannot constrain a simple path and no returned item must unlock a held gate.
The proof excludes consumables that cannot be carried initially or acquired
through usable hops' replacement items, so absent passes and unreachable charge
families do not force resource tracking.
Backward carried-gate proofs relax only when a returning hop is initially
usable; unreachable charge families do not widen those proofs.

The two Shilo↔Brimhaven carts use the native content's live fare:
`floor(carried_coins * 5 / 100)`, clamped to 10–200 coins. Their packed
consumptive requirement is the minimum 10, not a fixed 200-coin debit.
Route labels evaluate it against the balance after earlier payments;
missing-supply diagnostics invert that same rule across the remaining route.

Danger-zone permission is scoped to the route. Every search first applies
the zone filter without named or all-zone grants. If that pass finds a route,
it wins even when a granted crossing would be cheaper. A `NoPath` or
`BudgetExhausted` result next enables destination completion without a grant.
Only if that also fails may the requested named or all-zone grants permit
unrelated danger-zone transit. Hard transport, item, skill, quest and
wilderness gates remain unchanged.
Safety also outranks preferred-versus-fallback target priority. Within each
stage, preferred targets win, followed by fallback targets: first safe routes,
then no-grant destination completions, then granted routes. An acceptable
fallback in an earlier stage beats a preferred target in a later stage.
An origin may move continuously within and escape its active zones, but
cannot re-enter them without a grant. Without a whole-walk grant, completion
may enter and move within an active zone containing its selected goal but
cannot leave it for transit. Inactive portions of a level-rule zone do not
grant permission across its active portions. The same transition predicate
applies to walking, transport and teleport landings.
The filter queries goal membership only for an active, unexempted landing;
ordinary safe tiles do not perform a target lookup. A pass without a selected
completion destination does not scan source zones for destination exit rules.

A goal-side reverse proof uses that predicate for deep zone goals, capped at
64 reverse expansions. A closed proof skips the impossible safe pass; an
open or abandoned proof retains the normal forward-search budget. Thus a
deep-zone goal need not exhaust the safe-reachable world, and exhausting
the safe budget does not suppress its permitted completion pass.

Single-target refusal diagnosis requires a strict `NoPath` and a route that
still satisfies the same hard gates with zone restrictions lifted. It names
only the active zones blocking transitions on that best all-zone-exempt route,
using the original transition rules: one-way escape from active origin zones
(re-entry is reported) and entry into the selected goal's active zones without
allowing transit out of them. A sufficient witness on the best route is reported
rather than every blocked alternative. Multi-goal diagnosis searches every
goal under a bounded shared allowance, reserving the zone-check share.
A completed witness can name a blocking zone; a witness from a cut search is
only a hint, not a proved cause. Reports identify checks that did not finish.
Both quest-gate searches must finish before that cause is marked checked.
Retained-byte accounting includes the continuation's witness hint, and an
empty first-goal request returns immediately.
Script bank-fetch refusal hints probe at most eight candidate goals, each
through the existing bounded router searches, rather than running a separate
bank/zone diagnosis for every Area tile. This optional hint budget does not
truncate the route's goals or authorize a route; targets beyond it may have
no bank-fetch zone attribution.

### Survivable-risk facts (`script::combat::risk`)

`risk::assess` computes an `Arc<RouteAssessment>` from the immutable found
route, its zone table, shared combat/risk tables, permissions and a compact
`RiskInput`. It is compute-only: it does not request another route, admit a
walk, install an observer or execute an escape.

`risk::odds` provides the no-action probability core used by assessment and
admission. It does not change the escape net.
`hit_chance` uses inclusive attack and defence rolls, where a tie misses.
`HitChance` rounds that probability upward into four bytes.
An `Attack` event draws uniform inclusive damage after its accuracy roll.
`Certain` and `Poison` events deal their full amount.

`death_bound` computes the probability that total damage reaches the initial HP.
It credits no food, prayer, regeneration, or escape.
Canonical distribution order makes shuffled input produce identical result bits.
`DeathBound::admits` compares `bound + visits * f64::EPSILON` with the limit.
The visit count records probability-cell multiply-adds.
The limit constant is `DEATH_BOUND = 0.01`.

Both probability functions use two 128-cell rows, or 2,048 stack bytes.
They allocate nothing and add no retained per-bot state.
An `Event` occupies eight bytes.
`EventBuf` owns 16,384 heap bytes plus a 16-byte owner on 64-bit hosts.
The caller creates one buffer per worker, not per bot.
Push and clear reuse that allocation.
More than 2,048 events or HP above 127 returns `UnknownWhy::Overflow`.
Zero HP or an invalid attack probability returns `UnknownWhy::MissingFacts`.

`escape_floor` computes all HP tails in one convolution.
It returns the smallest admitted HP, zero when HP 1 passes, or `hp_max + 1` when none passes.
It is a pure primitive for the later net integration, not a current net trigger.

The assessment retains every engaged zone interval and crossing; the first
eight crossings are display summaries only. Acquisition uses the router's
activation predicate, carves and stationary shapes. Pursuit continues through
the engagement envelope, with transport holds and projectile tails included.
Retreat stays in the same walk leg, and teleports are never credited as
on-foot exits. A crossing with neither on-foot exit is `Unsurvivable` with
`NoWayOut` in its reason unless the walk has danger permission. An implicit
endpoint-completion grant never removes that refusal.

Live and estimated attackers are always summed, even when their identities may
overlap. `attacker_count(live, estimated)` has no scene-cap parameter: a built,
distance-limited or count-limited scene cannot certify coverage or erase a
retained live row. The per-row single-way flags stay false; single-way combat
is counted in the timeline instead (below).

Admission builds one attack timeline and computes an upper bound on death.
Each exposed NPC contributes one attack per its own attack interval, including
the first exposed tick. All zones and retained live attackers are summed,
except where single-way combat applies (below).
Curated hazards and already-launched hits contribute certain damage.
The check credits no food, protection prayer, or escape action. It admits a
crossing when the bound is at most 1%. Display-only damage and floor totals
saturate at their field limits; they do not turn a numeric bound into overflow.
Unsupported facts, missing input, input locks, and a schedule above the event
limit remain explicit `Unknown` verdicts.

In single-way combat the content lets one NPC at a time attack a player:
`npc_check_notcombat` and `npc_check_notcombat_self`
(`npc_combat.rs2:372-389`) run at the start of every shared melee, ranged and
magic attack and refuse it while the player was in combat within 8 ticks and
`%aggressive_npc` is another NPC. They do nothing on a multiway map cell
(`maps/multiway.csv`, in the pack's multiway section) or for an NPC with
`npc_forcemulti`. The timeline counts this when the pack carries a multiway
table. Overlapping shared-attacker intervals of at most 8 ticks form one
cluster, across NPC kinds, only where every relevant tile widened by reach
is outside the multiway table. The cluster uses the smallest interval and
strongest maximum hit and hit chance. Acquisition and attack exposure remain
separate: `threat_contains` and `attack_first` still govern damage.
For on-hit combat-variable writers such as shades, every slot rolls damage.
An NPC death can clear the player's combat tick. A cluster of `k` NPCs adds
up to `k - 1` immediate attacks for recoil deaths, plus one for each retained
live attacker that queued damage or poison could kill.

The cluster bound is used only when `RiskInput::own_damage_clear` is proved:
the unique observed Dwarf Cannon quest row is not complete (no placed cannon),
the five damaging-combat XP rows are zero or have stayed quiet for 10 ticks
(no queued own hit), and no own poison can still run. Content-derived
`poison_items` identifies poison-capable weapons and ammunition by parameter,
not name. Its worst timer window is 910 ticks (30 pulses of at most severity
30, plus the 10-tick damage queue). `BotCondition::poison_armed_at` records
an XP change with a poison-capable item worn since the previous change, or
one worn or carried at the first complete session frame. An unreadable worn
set counts as worn. An XP change after an incomplete frame or across a
multi-tick observation gap also arms that clock, because intervening equipment
is unknown. A currently worn poison item additionally requires 910 quiet XP
ticks. Missing facts prove none of these conditions.

Admission uses the smaller of the cluster and all-summed bounds only with that
precondition; otherwise it sums every attacker. A missing multiway table, a
nearby multiway cell, `forcemulti`, a bespoke attack or an interval above 8
keeps its independent schedule. Another player's damage to these NPCs remains
an environmental premise, not an observed guarantee.

Known poison retains its largest observed pulse until a confirmed cure or
death and respawn. An onset line invalidates an older severity. The live
slot observer publishes `PoisonWindow` only while poison is Unknown, with the
remaining clean ticks, whether a click was accepted, and the last reset cause.
It needs 31 clean observed game ticks after an accepted walk click or
interaction to prove Clear. Interactions restart this window; movement counts.
A skipped or duplicated observation restarts the clean count, but retains a
previously dispatched click. Without a dispatched click, clean observations
alone cannot prove Clear.
A hitmark kind above two invalidates the session until reconnect.

For Unknown poison, admission first charges the selected content's worst pulse
at tick zero and every 30 ticks throughout the route, including safe gaps.
If that bound fails, it tests the same route without poison. A passing clear
bound admits with `WaitForClear` at the last safe retreat index. The follower
sends no hop past that index while the fact is Unknown. At the retreat tile it
waits for the published remainder, not a new full window. One skipped or
duplicated observation can extend that deadline to cover the restarted clean
window, but only while dispatch acceptance remains valid. The hold permits
one such extension. It covers the next update after one missed deadline update,
then a fresh 31-tick window. Thus, the total wait is at most the initial
remainder plus 32, never more than 63 observed game ticks.
Further gaps cannot extend the deadline again. Clear, poison, or cure evidence
still takes precedence on the final tick. An unresolved deadline reports
`PoisonUnsettled { waited, cause }` with the last reset cause. A modal, guardian
hold, incomplete fact, incomplete dispatch trace, or relog still clears
acceptance. A position change alone does not reset it.
If there is no safe retreat index, the clear bound admits without a hold.
Poison alone never refuses a route without entering crossings.

The `poison_long_approach` live test proves Clear before retreat through the
captured route identity, a unique owned WalkAttempt aim before the retreat
index, its acknowledged map flag, and observed movement toward that aim.
The client can move between authored route points, so the sampled player tile
is not treated as an exact route index. Missing capture facts, changed
ownership, and retreat or off-route aims do not qualify. The 31-tick Clear
window and all movement and hold limits are unchanged.

`RiskTables` is immutable and reused across assessments. Ordinary slot
creation does not construct it. Host admission initializes combat/risk facts
lazily once per bound `NavWorld`; its retained route assessments share `Arc`s
rather than rebuilding facts for each bot.

The estimate builds a compact `KindRisk` for each selected NPC from its
`NpcNameRow` and `CombatTables`, keyed by NPC id, and reads a zone's facts
through the zone's `nav_planner::contract::ZoneKindView` (NPC id or curated hazard
damage); no pack kind-row index reaches the estimate, and it does not change
routing or pack format. Maximum hits reuse the shared `npc_max_hit` helper,
and attack intervals
use `CombatTables::npc_rate` (the selected combat parameter defaults to four
ticks). Missing NPC rows or stats, unsupported styles, and values outside the
compact model stay explicitly unknown rather than becoming zero-risk facts.
Attack style is explicit: absent `attack_kind` maps to Melee; Magic, Mixed,
dragonfire and counter-protect kinds stay unsupported.
Ranged rows also fail closed if their rate permits overlapping launch impacts
or their flight exceeds `PROJ_LAG = 3`. That value is an explicit tuning/
inference choice, not a measured upper bound from revision 289: its selected
NPC facts currently contain no pure `Ranged` attack-kind rows.

The NPC extractor publishes `poison_severity` and `forcemulti` from
`poison_severity` and `npc_forcemulti` parameters, including their selected
content defaults. Poison damage per 30-tick pulse is `ceil(severity / 5)`;
nonzero poison is unsupported on members worlds but retained as a fact on
F2P. The conservative unknown-poison bound scans every selected NPC row, not
only NPCs present in a zone; on revision 289, eleven poisoned rows yield a
maximum severity of 55 and a bound of 11 damage per pulse.
If any selected NPC row lacks poison severity, the bound is `u8::MAX` and that
kind is `MissingFacts`; an absent schema field never means zero poison.

The extractor recognizes Mort'ton's shade family from pinned content: the
`[ai_opplayer2,_shade]` handler and the `shade_attack`, `shade_meleeattack`,
`shade_playerhit` and `npc_melee_attack_roll` routines of
`minigames/game_mortton/scripts/mortton_shades.rs2` and
`npc_combat_melee.rs2`, compared by normalized text. A Loar, Phrin, Riyl, Asyn
or Fiyr Shadow (`next_npc_type` set) has `combat_transform` of its Shade, and
the Shade attacks in place with the shared melee roll: it is not bespoke, and
`combat_vars_on_hit` is true because `shade_playerhit` records combat variables
only on a hit. A changed routine leaves both rows bespoke and the awakening
unknown (`MissingFacts` at admission). The shade's hunt rule
(`huntmode=shades`, `mortton_shades.hunt`) is not modeled: a shadow counts as
attacking wherever the model already counts an aggressive NPC.

| Revision 289 NPC | Maximum event | Attack interval |
| --- | ---: | ---: |
| Ice warrior | 6 | 4 ticks |
| Armed zombie | 3 | 5 ticks |
| Giant spider | 3 | 4 ticks |
| Aggressive pirate | 4 | 5 ticks |
| Jail guard | 3 | 5 ticks |
| Pack wolf | 3 | 4 ticks |
| Pack wolf leader | 7 | 4 ticks |
| Mugger | 1 | 4 ticks |
| Poison spider | 7 | 4 ticks |

The poison spider remains unknown on members and uses its numeric hit/rate on
F2P. Curated hazards are separate from NPC stats: the Ikov lava bridge has a
known 20-damage acquisition event; hazards without curated damage remain
unknown. The hazard's nonzero rate sentinel is not a repeat interval.

### Shared host admission (`host_play::admission`)

Native/v2 walks, manual WalkTo, bulk WalkTo and BankBudget sub-routes use
one assessment/admission seam. It preserves the original route/prefix and
teleport, wilderness, explicit avoid and quest authority across refreshes.
No survivability retry relaxes a hard constraint, and no zone name is matched.
Proceed uses the ordinary all-zone search and retains the honest assessment
for information only. Avoid uses strict/endpoint routing and enforces the
death bound when the walk's decision says so. It never re-searches by zone name.
Actual kernel searches include endpoint/area/bank diagnosis paths and are
counted in tests. One top-level all-zone call can still run the router's safe
and granted stages; it is not a claim of one Dijkstra kernel. Refusal
diagnosis repeats the strict call before its all-zone witness.
Permission lets the router enter zones; it never omits attacks or bypasses the
death-bound check. `Estimate.permitted` only tells the assessment that the walk
has danger permission, so a deliberately requested no-exit endpoint is not
refused as `NoWayOut`. Router endpoint completion is not permission. Tests
cover both cases on the same no-exit route and retain death-bound refusal when
a permitted walk crosses a lethal zone.

Danger permission for a script walk is one decision: `permitted = global override || script request`. The global override is the Danger routing level `Always` in Nav config; it has no exception and applies to every walk, Quester included. A compat v1 (rs2b0t-compatible) script counts as the global override: it walks as if the user set `Always`, with no guard and no check (its frozen behavior). A script requests through its Script prefs (**Allow danger zones** on a native card, granting that script's own walks), a walk option `Allow`, or a named crossing: a Quester stage or step `cross`, or a compat `crossZones`. A walk option `Forbid` has no danger effect. A permitted walk may cross any zone, with no limit on how many zones a script names. The two sources differ in how the walk is judged. With the global override (or compat v1) the walk uses `Proceed`: it goes, and the model's bound is logged for information. With a script request and the override off, the walk uses enforced `Avoid`: survival admission refuses the walk when the 1% death bound fails, using whatever food credit the assessment carries. Every permitted native crossing, from either source, arms the walk's food guard (eating refuses nothing); a compat v1 walk gets no guard. The WalkTo-only **Route through danger zones** checkbox is a separate user action: one admission for the current picker opening, never persisted; it is the user's own override for that walk (`Proceed`). The prerequisite grants (Nav config **Allow dialogue steps on walks** and **Allow starting quests on walks**, both default on) compose differently: the global switch or the script's own grant allows the step, and only a per-request Forbid narrows it.

One function owns the danger decision: `DangerLevel::decide` in `host_play::walk_permissions` returns a `DangerDecision` (permitted, policy, enforce). Native and Quester walks (`native_admission`), compat, compiled and watchdog walks (`compiled_options`) and manual WalkTo (`WalkGlobals::manual_decision`) consume it; each walk's zone grant (`DangerDecision::zones`) and its admission (`Admission::from_decision`) come from that value, and no route path rebuilds permission or enforcement. A compat walk's `crossZones` reaches the decision as a request, also when a machine-owned native walk (for example Banking.open's stand walk) runs inside it.

The headless `panel.survivable-checkbox-default-escape` cell drives the actual
ImGui checkbox and panel confirmation into a profile-bound host. It checks
checkbox-off refusal, request-local opt-in with an honest probability bound,
and default escape without a grant. Its synthetic snapshot and map isolate
this UI seam; the Engine L probability cell separately checks real movement.

Refusals distinguish `NoRouteWithinBounds { tried, last }`, `Unsurvivable`,
`Unknown`, `PoisonUnsettled`, and `EscapeInProgress`; an ordinary hard no-path
does not invent an assessment. A found route carries an assessment even
when refused. Manual success returns `WalkRoute { route, assessment }`,
and the manual error retains the assessment/refusal and shared explanation
for the outcome line. A route-less refusal retains any diagnosed zone names
without another router probe. The current or last assessment/refusal reason
survives an unarmed or completed walk.
The focused risk projection never waits on a slot-held arm: it keeps its last
shared answer until an available poll and clears it on a focus change.
Missing scene facts remain `Unknown(MissingFacts)`, not invented overflow
or unattributed damage.
Proceed/Always and compat v1 retain the bound for information and say that
the walk proceeds without the check. They do not arm a poison hold.

Before following a worker result, publication compares the observed HP,
food, prayer, position, live actor/due identity, poison and cleanup debt.
Changed inputs are reassessed and may refuse entering crossings before movement;
zero entering crossings always remain admitted, including missing facts or an
unknown attacker. Leaving a zone the origin is engaged in (inside its active
acquisition area, the router's origin rule) is escape exposure, not a crossing.
An origin only inside a pursuit envelope is not engaged: walking into that
zone's acquisition area is a crossing, as is re-entering after an escape.
A failed assessment (for example `Unknown(Overflow)`) proves nothing about
crossings, so every enforcing non-Proceed admission refuses it.
Bank-bound and observed post-fetch routes use the same seam; bank completion
keeps the precomputed final route and reassesses it without another search.
Both frontends publish manual admission above their outer hold/mover gates;
publication itself never sends movement. One slot ownership projection
freezes manual/scenario movement during script Starting/Running/Paused/
Stopping, native movement or an existing escape obligation.
Advisory `assess_walk` never acquires that movement ownership.

Danger routing has three levels: **Never**, **When survivable**, and
**Always**. **Always** is the default global override. The middle level stores
`nav.allow_danger_zones=false` and `nav.survivable_routing=true`. A saved
middle-level pair remains selected when read. Reading it does not rewrite the
file. If both stored bits are true, **Always** takes precedence.

While `NET_AVAILABLE` is false, **When survivable** behaves exactly like
**Never** for every script, walk and crossing combination. It uses the
runtime safety net only when that net is available. Changing the level writes
both stored bits together.

With **Never** or **When survivable** and `NET_AVAILABLE` false, a walk with
no danger request keeps exactly the router's outcome and route, including
origin-inside walks and destination-zone completion. Its assessment is
informational, not a new admission refusal; a manual NoPath neither creates a
walk arm nor stops the one already walking. A script's request is enforced.
The live observer, ordinary-walk safety behavior and escape execution belong
to integrated acceptance; no Clear poison state or preflight movement is invented.
Only the integrated gate, with the required live cells, v17 cutover and
full FLOOR, may flip `NET_AVAILABLE`; a poison-observer merge by itself does
not enable it.

`Traveller::follow` walks loc hops and fires packed OP_NPC, boats,
gliders, webs, EssenceSession, Shantay, Al Kharid toll dialogue, and teles.
NPC-backed hops use the live NPC tile (search radius 8). The paid 10-coin Al Kharid
toll, Boat and Npc affirmative fare choices recheck current carried supply
before clicking. Glider landings settle Chebyshev 1. Spell buttons and charged
jewellery operations recheck live skill/item requirements before sending;
an unbound control waits within the hop budget and identifies the missing
control on expiry. Adult spirit-tree gate choices follow the live
“Where can I go?” label even when only one packed destination survives.
Agility waits packed `edge.ticks` after land. A teleport hop that never
lands (a server-refused wilderness cast) stalls after the hop budget;
the spell or rub is not resent.

An agility crossing that the server refuses because another player holds the
obstacle is tried again. The refusal is the content's own text, seen while
the player still stands on its send tile: the chat line "The ledge is being
used" (`agility_dungeon.rs2:53-56`, loc 2303) or the "The rope swing is being
used" page (`shortcuts.rs2:130-132`, locs 2322 to 2324). The hop waits the
content's hold in observed game ticks (9 for the ledge, 5 for the rope swing:
the shared reservation lasts at most `map_clock` + 8 and + 4), presses the
page's continue button, and sends the interaction again. A hop that does not
move for longer than its baked `edge.ticks`, and shows no such text, counts as
dropped and is sent again at once. One hop clock runs from the hop's first
send and a retry does not restart it. Refused tries, holds, the accepted try
and the landing delay all draw on the original hop budget (60 ticks by
default), so the retries are finite: a ledge that stays busy gets seven
sends. A retry is sent only while the clock, including the ticks the
current poll observed, is within the budget, so a poll that comes late never
sends after the deadline. A crossing whose landing delay has not ended when
the budget is spent stops there as `Stalled { why: Expired }`, even if it
would have ended later. The final `Stalled` carries the real send count and
`last_refusal` (`TransportRefusal::Busy(text)`, or `NotStarted` for a silent
drop), also for a caller with no `on_event`. Every refusal reaches `on_event`
as `TravelEvent::TransportBusy`. Transport, approach and landing clocks count
observed game ticks, one per `PLAYER_INFO` packet: a snapshot rebuild that
observed N packets adds N, a repeated read of one snapshot adds none.

Absolute vertical same-coordinate Ladder/Stairs hops retain the footprint of
the observed loc actually clicked. Arrival is on the destination plane within
that footprint expanded by the hop's one-tile landing tolerance, rather
than within a symmetric radius of the nominal origin. This accepts far-edge
landings from multi-tile stairs without accepting the opposite side, a
distant tile, or the old plane.

Content-derived player-relative Ladder/Stairs edges, including supported
gangplank Cross edges encoded as Ladder, carry `player_delta: Option<WorldTile>`.
Forward routing translates the actual admissible takeoff tile by that delta;
backward reachability proves the same takeoff-to-landing relation, rather
than using the loc anchor's nominal landing. A route leg's `edge.to` is its
planned landing, while `player_delta` is retained for live settlement.
The follower translates the exact tile from which it sent the op and uses the
caller's unchanged `close_enough`; reaching an unrelated nominal/planned
landing is not arrival. Absolute horizontal edges continue to settle at their
absolute `to`. No arrival tolerance is enlarged.

Radius walk goals use a Chebyshev margin. Plain tile goals keep the margin
centered on the requested tile, even when a loc or decoration occupies it.
A goal is loc-backed only when the caller explicitly supplies loc identity
(native `WalkRequest.loc_id`, as used by Gatherer and loc interaction recovery).
Compat `walkTo(x,z,r)`, Quester stand tiles and bank stands are plain tile goals.
Their packed endpoint filter and observed arrival share one reach rule: both
exact reach and open-wall adjacency to a solid target use a reach-work budget
of `(2 * radius + 1)^2`, the size of the requested goal region, rather than a
fixed step limit. Live probes read the current player's cached flood ranks;
packed probes borrow collision data with bounded, call-local scratch. This
adds no retained per-bot state and does not widen the Chebyshev margin or
weaken wall checks where collision is observable.
The planner clamps both the goal box and its reach-work radius to 104.
It classifies packed candidates in batches, sharing directed collision steps
and reach-rank bounds; shortest path distance alone is not the arrival rule.
Only undecided ranks need an ordered forward probe, preserving the shared
predicate even for asymmetric walls. Floods leaving the initial collision
window continue through lazily populated 32-by-32 dense pages shared by the
landmark bounds, batched wavefronts and ordered probes. Bounds also read
directed steps from unprepared window-boundary tiles, so another candidate
cannot hide an arrival route that hugs the boundary before leaving it.
Epoch-stamped marks reuse the exact-probe scratch; a cache edge is never
treated as collision. Page buffers and per-cell scratch reserve a shared
budget-derived allowance once per call, avoiding incremental reallocation
chains while keeping page population lazy and the cache extensible.
These structures avoid repeated per-tile world lookups during a flood and
add no retained per-bot state.
Failure diagnostics reuse the same computed goal list rather than filtering
it a second time.
For an identified loc in scene with a known footprint, distance is measured
to its full rotated footprint rectangle, not its south-west anchor. A legal
stand must fit that margin and pass the shared live wall/force-approach rule.
Off-scene or unknown loc footprints use the plain anchor-radius estimate;
they never flood connected solids. The same owned walk is re-planned when
its target enters the scene, its footprint becomes known, or a known
footprint vanishes before arrival—not on every tick at an unchanged
estimate. Live operability proves loc arrival while
the identified loc remains present. If it is absent or replaced in a ready,
loc-observed scene, the walk instead settles through the plain tile predicate
so its caller can reselect a target. Off-scene targets still defer.
Exact tile walks are unchanged.

Native callers accept only an `Arrived` receipt as arrival proof. A
correlated successful terminal route receipt is held while authoritative
local-actor motion is still moving; failed, blocked, evidence-required and
cancelled receipts surface promptly. Motion is carried explicitly through
the isolate snapshot; old snapshots report it unavailable, not stationary.
The walk's deadline is a progress watchdog. The route follower bounds every
wait with its own clock (a moving or unsent walk hop, a transport leg's wait,
approach and hop clocks, the scene settle and the stun window;
`crates/nav-executor/src/traveller/progress.rs`) and ends its follow when one
passes its bound. Each time the follower starts a clock it posts progress to
the walk's owner, and the owner's deadline is that observation's eligible-tick
count plus the longest clock in force plus one. A walk that gets no progress
for that long fails. Before the follower's first progress a walk waits 61
ticks (measured: 1). A hold, a pause and a blocked interval do not spend it.
Known limitations: the guardian's hold kinds that have no tick bound (Dialog,
Pick, Mime, Box, Lamp, Hazard, LostTool, LostGear and trapped) suspend the
deadline for as long as the hold lasts, and their owner bounds them (GH-001).
A follower that keeps starting clocks without moving on (an oscillating
route, a route-safety hold that restarts its clock on each poll) keeps
posting progress, so it suspends the deadline too; its own liveness is the
follower's. A hop planned while the player is off the route can get a budget
up to its leg's length; its clock is posted with that length. A host pass
that deliberately skips the follower for longer than the longest clock (a
walk guard that blocks it) ends the walk.
`NeedsEvidence` preserves its typed quest gates through native walk adapters.
Quester Stops with a `needs-evidence` failure; it does not retain an unused
copy of the gates after reporting that terminal block.

Manual movement takes ownership before frontend or script follow. A matching
native walk completes once with the normal `WalkEnd::UserInput` receipt
(`blocked=None`), ahead of arrival, deadline and evidence checks. The slot
detail says “cancelled by user input” (not an action error) and clears when a
later walk is armed or another walk outcome is published. Cancellation
invalidates the old route generation and clears pending route/bank work and
cancelled carry.
Requests queued from an older observed walk-outcome sequence cannot restart that
owner, and live route-less walking composers stop through the shared intent
sequence. Already operator-paused or reconnect-carried script work keeps its
existing Resume behavior.

The shared navigation preference `nav.pause_script_on_manual_walk_abort`,
displayed as “Pause script on manual movement,” defaults to ON. With it ON,
manual movement pauses a running script that owns an active walk, a live
native action, or a live `api.gather` or `api.combat` session. Native actions
count even while fighting or gathering in place. Any running Load script
(including rs2b0t scripts) pauses, even without a walk, session, or native action.
A built-in script between actions does not pause unless it still owns a walk.
The preference never gates intent detection, cancellation, or the posted
outcome. With it OFF, walks and API sessions still end normally, including
compat `false` and the v2 `user-input` reason. Other in-place work can continue
unless its native family handles takeover, as Quester fights do. A native
script may make a new decision after an explicit Resume, but the cancelled
request, host carry, queued pre-takeover walking work, and watchdog recovery
are not replayed.
For compat walks, watchdog-owned replacement routes retain the original
request, key and generation for this terminal; their internal zero id does not
replace the caller's receipt. Native-owned recovery ends its typed walk to its
owner instead of carrying a receipt-only compat identity. Takeover also
restamps gameplay progress, so leaving pause OFF does not immediately trigger
a stale WedgeWalk recovery.

The detector classifies movement intent, not successful displacement. It accepts
user-owned viewport and minimap clicks, qualifying world-menu actions, and
TUI Manual steps. Unwalkable or same-path clicks count even when no movement
follows. World-menu Examine and Cancel selections do not count. Script-generated
input, inventory, chat, main-modal widgets, and unrelated keyboard input are excluded. The
documented residue remains: a rare pointer jump from a hovered world-menu
action to side chrome can invoke the last-drawn default action without passing
the world-pointer classifier; spellbook/jewellery teleports and dialogue travel
are also outside this takeover rule, and standalone client-window input is not
claimed.

Quester plans a failed native walk again at most once, on a later observed
game tick, and then treats it as the owning step's terminal. A `Failed`,
`Blocked`, `RouteEnded`, or `Stalled` receipt earns one fresh plan from the
observed position; `NoPath` earns one only from a tile other than the one it
failed from, and a straight-wall door approach that found no route first
probes the wall's own tile. An approach that picks another target after a
failure, such as the door that comes into view once the walk to its anchor
failed, starts an allowance of its own, at most twice in one step. Waiting for
that tick, a pause, a hold, or a tick whose event is spent costs nothing.
Manual input, a death, and a server relocation end the step at once, and
missing quest evidence blocks it with the required gates in the reason. When
the allowance is spent, or a refusal finds nothing changed, the step is
`Blocked` with the host's detail of the last failure. This applies to explicit
walk steps and approach walks inside talk, interact, use-on, buy, make,
gather, trade, seek, and combination-lock steps, to the door recovery of a
reach, and to the return and abort walks of a quest fight. The step does not
advance to its interaction. A terminal blocked Quester run requires an
explicit Start; **Read Journal** cannot revive the old run. The host and
native action still publish one correlated receipt for each request.

## Traveller (`nav-executor`)

Consumers use `nav_executor::Traveller` (re-exported at the crate root; the
`traveller` module stays private). `Traveller::follow(client, snapshot,
route, &mut options)` is **pollable**:
call it once per delivered server tick; it returns `None` while in
progress and `Some(TravelOutcome)` at a terminal state
(`Arrived`/`Stalled`/`Refused`/`Blocked`/`EvidenceUnproven`/`GaveUp`). One driver send per
call. `TravelOptions { close_enough, budget_ticks_per_hop, max_hops,
teleports, edges, quest_evidence, on_leg, on_event }`.

`Blocked { at, leg, why }` carries a typed `nav_executor::BlockedWhy`.
Each reason keeps the previous diagnostic text through `Display`.
Consumers match the reason variant when they need a decision, rather than
parse its text.

`Traveller::current_wait_status()` reports what the active follow is waiting
for as `Option<(TravelWaitReason, Option<WorldTile>, Option<LocId>)>`: a
typed `nav_executor::TravelWaitReason` (`as_str()` keeps the previous log
text), the associated tile when there is one — for a pending transport
this is the edge anchor `at`, not the click target; the precise click
target remains `current_aim()` — and the packed
loc identity as `nav_executor::LocId` (`get()` returns the raw `i32`) for a
pending transport. Consumers match the reason variant rather than parse its
text. The host logs one info line after 10 observed game ticks without tile
progress, naming the request, tile, wait reason, target, target id, aim and
route destination; movement, a new request, or the walk ending resets that
log limit.

The shared `host_play::WalkArm` exposes `current_aim()` and `essence()` for
overlay and route-planning reads. Its `traveller` field remains public for
existing struct literals, but readers use these accessors.

Arrival radius is the Chebyshev distance treated as arrived at a hop
target. `close_enough` defaults to 2. Legs with an exact planned
`takeoff` settle at radius 0 on the planned landing; teleport hops accept
radius 2 and glider landings radius 1 whatever the runner passes.

- **377 bounded walk hops:** an endpoint shortcut must be within both 20
  straight-line tiles and 20 remaining packed-route steps. Otherwise the
  next target is at most 15 route steps ahead, still clipped to the loaded
  scene. This avoids spending one finite hop budget on a long folded
  local path around a nearby wall or fence. It does not extend the hop
  timeout or change the 274/289 endpoint shortcut.

- **Stalled walk recovery:** five distinct game ticks without tile progress
  or actor movement reissue the current aim, even if the map flag remains.
  A delayed action or queued modal can block successive accepted clicks;
  each reissue starts a fresh idle window, not a new hop budget. Movement
  resets the idle window, duplicate observations do not advance it, and
  recovery does not consume another `max_hops` slot.
- **Planned-step walk budget:** each walk hop is allowed the larger of
  `budget_ticks_per_hop` and the planned steps from the current route tile
  to the accepted aim. Walk speed consumes one route step per game tick
  (engine `PathingEntity.ts:144-149`). The count uses observed game ticks
  through the shared tick counter: duplicate polls inside one tick add
  nothing, batched ticks add each elapsed tick, and a backward clock
  credits one tick. Recovery keeps the original allowance, so a stopped
  walk still ends after a finite wait.
- **Movement has a finite extension:** its cap is the larger of the old
  fixed 60-tick bound and 125% of the original planned allowance, rounded
  up to a whole tick. A custom short hop cannot expire before that old
  bound. The measured maximum was 149/145 of the allowance across nine
  completed maze/Priest walks. The 5/4 factor leaves 21.64% above that
  maximum (`WALK-STALL-1029/r1/budget-ratios.json`). Server-path turns can
  continue even when their Chebyshev distance stays unchanged.
  Pacing between two tiles or drifting away cannot extend this cap.
  An idle hop still expires on the first observed tick past its original
  allowance. Recovery does not reset either limit.
- **`Stalled { why: EndBlocked }`:** no walk of the follow was accepted,
  the player stands within one tile of the route's last tile on its level,
  and the client refused the click onto it on five distinct ticks (frozen
  `'blocked'`). The player is as close as the
  live scene allows. Script walks publish it as a settled route end flagged
  blocked (`walk_outcome_blocked`), and `walkResilient` returns true on it;
  other callers end the follow as for any stall.
- **Scene settle:** a transport's approach click the client refuses
  (unreachable, off scene, scene unavailable) is retried two ticks later,
  three times per follow, before the follow ends `Refused` — a region
  rebuild briefly empties the client's local route (frozen
  `CANDIDATE_SETTLE_TRIES`).
- **NPC-backed Boat/Npc/Glider recovery:** choose an operable stand by live
  scene-route cost, re-picking reachable same-type NPCs and retargeting a
  wandering NPC before the old approach settles. The shared stand predicate
  requires a cardinal shared edge without a wall and excludes the NPC's
  footprint. A diagonal stand is tried only when no cardinal stand exists; it is
  a bounded probe, not engine parity (the engine's NPC reach has no diagonal
  case), so it usually ends in the retry limit rather than a ride.
  A fresh server reach failure permits at most three actual interactions in
  one leg budget, including approach and fare dialogue. Retry watermarks
  advance after each send, failed stands/instances lose priority, and an
  open fare dialogue is never cancelled by re-clicking the NPC. Missing or
  changed tracked targets and unrecognized dialogue choices produce an
  explanatory terminal `Blocked` receipt; attempt exhaustion names its
  actual attempt count. Duplicate snapshot polls do not spend this budget.

- **Door legs with a packed open leaf or cardinal crossing direction:**
  directional Door-kind edges use state-aware recovery from the first poll,
  except dialogue doors and slashable webs. This covers swing doors, gates
  (1551→1552, 1553→1556), held-item doors (brass key), scripted
  `open_and_close_door` doors with a `next_loc_stage`, and cardinal scripted
  doors whose content does not leave an open leaf. Open the matching closed
  loc promptly and walk through a packed open leaf when it reads open. Re-read
  the matching loc family within three tiles of the door's anchor, including
  shifted double-door leaves; never click an open leaf's Close operation,
  also when it opens while the approach walk is finishing. A self-closing
  scripted door's temporary displaced leaf is not an open passage: wait for
  the exact closed loc to return, then retry against that loc. If another
  player closes a swing door before crossing, re-Open at once when the leaf
  was seen open since the last Open; a leaf that never opened is re-Opened
  only after it has read closed for 2 ticks, a window that doubles per
  unanswered Open. With a three-tick self-closing swap, the default 60-tick
  budget accommodates the initial Open and up to four retries (at ticks
  0, 4, 8, 16 and 32 when each accepted operation causes the swap); three
  concurrent travellers need only two retries after the first crossing. All
  retries and open-state walks stay inside the original hop budget, which is
  never reset, and the terminal receipt counts actual interaction attempts.
  A post-Open step from the door tile goes out only once the leaf reads open
  or the wall step is clear; earlier, it would cancel the queued Open. Once
  the player has crossed, a closer behind them cannot draw them back to the
  door.
- **Other door legs:** directionless scripted doors without a packed open
  leaf retain the one-interaction settle and wall-clear post-Open step;
  dialogue doors retain their dialogue proof, and slashable webs retry only
  on an observed cut failure. An exhausted crossing or approach ends without
  a last hopeless Open or a second full wait budget. Losing the connection
  reports `Dropped` only if the attempt made no tile progress; otherwise the
  hop is `Expired`.
- **Blocked approach onto the next door's open leaf:** when the client
  refuses the walk leg's final endpoint as unreachable, the end tile is
  adjacent on the same level, the next leg is a door with no exact
  takeoff, the matching live open leaf stands on that end tile, and the
  scene can reach the door's far side from the current player tile, the walker
  completes the walk leg and starts the door leg. It never clicks the
  open leaf's Close operation. The door leg then runs its normal
  crossing rules inside the original hop budget.
- **Entrance refusal before sending:** the traveller rechecks a transport
  leg's content exclusions against the live snapshot before any transport
  send. A failed exclusion ends the leg at once as
  `TravelOutcome::EntranceRefused { at, leg, requirement }` — naming the
  typed `EntranceRequirement` — without sending. This never moves, equips,
  deposits or unequips anything to pass the gate.

## Route inspect (preview)

Pure preview is a separate host job from walking. It never arms Traveller,
never latches a bank session, and never changes ordinary walk policies.

- **v1** `Navigator.findPath(from, to, opts)`: wilderness on, bank-fetch
  off, teleports only from explicit catalog/policy bits. Default waiter
  timeout is 20000 ms. Returned hops include
  `locName`; `expanded` is omitted.
- **v2** `api.inspectBegin({ from, to, allow_* , avoid })` returns an
  isolate token. Query `inspectSettled` / `inspectValue`, or observe
  `snapshot.route_inspect_*`. `api.request({ op: 'inspect-route', from, to,
  request_id })` with `request_id: 0` is snapshot-only: the host still
  runs a real preview into `route_inspect_*` and does not create a
  waiter. Caller-invented nonzero ids are isolate-stale and never reach
  the host job queue. Token identity is the isolate waiter; admission
  identity is host unobserved retention plus the running/pending
  reservation. Begin arguments are registered in Rust; a later
  `inspect-route` with mismatched opts is `invalid-args` and is not
  queued.
- **Bound:** isolate unsettled waiters max 3. Host storage is a 2-deep
  published ring plus one held slot (CAPACITY=3). Admission counts only
  unobserved terminals (`seq > observed_seq`, plus `held`) plus the
  executing job, a pending-replace publish, and the new request.
  Observed history is not capacity. A registered token that fails
  `can_admit` is not accepted: its identity is posted in
  `route_inspect_refused_id{,_2,_3}` (3-deep mailbox, oldest shifts)
  and the isolate settles that waiter `stale`. The mailbox does not
  overwrite unobserved ring or held terminals. Last-seen
  `route_inspect_unobserved` may local-stale begin/authorize when it
  is already 3; that count can lag the next host drain, so authorize
  is not a reservation. Snapshot-only `request_id` 0 uses the same
  admit budget, never occupies the refuse mailbox, and leaves the
  previous published latest when overload refuses a new preview.
  Continuous id0 does not disable registered traffic; ACK progress
  admits either. Held flushes only from typed isolate `inspect-ack`
  after the snapshot is applied, carrying that terminal's generation.
  Snapshot send is not observation. Old-session ACK cannot free a new
  generation. ACK is sent when the isolate applies a terminal even if
  no later inspect request occurs.
- Conditional `allow_bank_fetch` preview labels `bank_planned` only after
  a PRE-state stand proof (or wear-only). Published hops are the post-state
  from→to transports, never bank steps or Traveller actions.

## BankBudget (`nav_planner::bank_fetch`)

WalkTo and script `walk_with` can opt in with `FindOptions::allow_bank_fetch`
(the panel/TUI **bank fetch** checkbox, default off). `find` itself stays
fail-closed: when only held, consumed, or worn item requirements are missing,
the host plans a fetch-and-wear session from the packed bank stand table
(`NavWorld::banks()`), walks to a standable access tile of the nearest
stand — same level first, then Chebyshev distance — (never the booth loc
or a teller spawn behind the counter), opens
it, withdraws only shortages, then wears any missing worn item while the bank
is still open; the Wear interaction itself closes the bank before the strict
search is re-run. A fetch with nothing to wear still sends Close after its
withdrawals. It never deposits backpack items: tools, quest items, food,
and existing route stacks remain carried, including for compatibility-v1 walks,
which enable fetch by default. Consumed resources use the full route's running
budget (two 30-coin fares need 60); reusable held gates use their peak requirement.
A bank fetch never relaxes a content exclusion: `forbidden_held` and
`forbidden_worn` stay in the fixed requirements the fetch diagnosis keeps,
and the session plans no deposit or unequip to make an excluded state
acceptable. An item needed both carried and worn reserves a separate copy for wearing.
Exact withdrawals use fixed bank amounts or Withdraw-X when needed.
Access tiles come from the one rule
the named-bank stands script bank walks use (`nav_planner::named_banks`):
standable and never the stand tile itself. BankBudget takes the tiles in
line with the stand (north, south, east or west), not the diagonals the
named stands allow, because a teller across a booth answers only in line,
and never a tile across a wall from the stand (a banker behind the bank's
outer wall does not answer from the street).

Packed stands are content-derived booths **and** NPC tellers
(`category=bank_teller`). Open uses that packed access — a teller stand
sends the banker op (and a dialog choice when the pack carries one), and
falls back to the same bank's booths, nearest the player first, when no
teller answers. Each step then waits until the live snapshot shows it
landed. Withdraw watches the backpack as the bank's side panel shows it
while the bank is open (the inventory tab once it is closed); Wear instead
watches the inventory tab and the worn set straight through the bank close —
the close itself is not progress — and completes when the item is worn.
A sent withdraw keeps waiting while the item has left the bank but not yet
shown up in the backpack; a sent Wear keeps waiting while the item has left
the backpack but is not yet worn. Every step has a bounded wait
(32 pumps, one per player tick) and ends the session with a logged reason
if it never lands, and a send already in flight is not repeated. The
script walk and the panel/TUI WalkTo share one step machine, one wait
budget and one in-flight latch.

**Closed bank:** the session is planned from the account's host bank
memory (`nav_planner::bank_fetch::BankRows`: `Play::bank_rows(name)` for WalkTo, the
slot's memory for script walks and route inspects), not from the open
bank, so a closed bank still plans a trip. While the bank is open the
memory mirrors it. What a shortage means depends on where the rows came
from (`nav_planner::bank_fetch::planning_rows`, design-bank-snapshot §2.4):

- `Session` (seen in an open bank since login): the rows as they are; a
  missing item is `NoPath` in place.
- `Unknown` (never seen, no hint file): no rows; `NoPath`, as before.
- `Hint` (loaded from the persisted hint at login): each item the route
  needs is assumed banked at the needed count, so the session makes one
  verifying trip. If the open bank does not hold the item, the Withdraw
  aborts the session (`the open bank does not hold the obj`), the memory is
  then `Session`, and the next WalkTo is `NoPath`. A whole-stack Withdraw
  that the live stack does not match goes through Withdraw-X for the
  planned amount.

  Radius walks to a solid tile and Area walks search a set of goals under
  what a session could fetch. With a `Hint`, that set is first diagnosed
  once (`nav_planner::router::find_first_missing_item_reqs_with_avoid`, the strict
  first-goal budgets) and the chosen goal's missing items are added to the
  hint for the search, so a hint that lacks a toll or tool still plans the
  one verifying trip instead of `NoPath`.

The bank a closed-bank plan walks to can be far from where the walk was
armed. When the session ends, a post-session route that does not start
where the player stands is found again from the bank under the live state;
if none exists, the walk ends with a logged reason.

Compat `Bank.*` and `Inventory.count` reads still see only the open bank.

## WalkTo picker

The panel's main-chrome **WalkTo** button fills the Game pane
(`crates/panel/src/picker.rs` + `walk_map.rs`). One application-owned
renderer draws at most 24 terrain tiles (258×258, `select_lod`) plus
one viewport overlay for optional map-owned grid/collision/NSEW/reach/flood
layers — not a per-tile ImGui quad mesh. Until the map cache is bound the
map shows a grid and `map imagery unavailable — cache not bound` with no
POIs. Route and destination are vector markers. Reach reads the bound pack's
optional `REAC` section, falling back to a legacy sibling `.navreach`; without
either, reach is unavailable. Wheel zooms toward the cursor; click
selects through
`host_play::walk_map::MapModel` (radius-16 walkable query, blocked clicks
stay view-only). Footer **Recentre** / **Walk** / **Send** consume that
pending destination once via `Play::map_walk` (the bot focused at confirm,
or a group of eligible wall bots); a missing origin or a running script
refuses instead of storing a later login dest. Local engines also get
**Teleport** (`Play::map_teleport`, loopback-guarded, focused-only). Close/hide
unregisters textures and drops CPU pixels. `BOT_CPU=1` still uses this
map path (panel UI GPU). `walk_status_text` mirrors the armed dest and
clears on any terminal outcome. Place names keep `/` as a stored world-map
line break; lists and canvas labels show a space. Canvas labels skip
overlapping text (markers still draw; at most 32 labels).

A present but non-standable origin refuses with `OriginNotStandable`
("observed player tile is not standable"), without queuing a route or
snapping across a wall. `NoOrigin` is reserved for a missing observed player;
a present invalid origin plane uses `InvalidCoordinates`.

## Manual-click LIVE regression harness

The ignored TUI tests exercise the production `TuiApp::on_key` → `dispatch`
path at 120×40 and 80×24, including the reachable persisted settings row.
The panel tests inject through production `Session::capture_tx`, preserving
the client's normal input path and CPU game-pane capture. The matrix covers
pause OFF and ON, watchdog-owned recovery followed by manual takeover and
Resume, a v2 cancellation consumer, group-member isolation, and route-less
resilient walking with pause OFF and with pause ON followed by Resume. Fresh
NPC and loc trials use the client's projected actor
bounds and actual opened world-menu rows, not fabricated picks or stale hover
rows. World-menu Cancel and Examine rows conservatively cancel too. Harmless
tab and right-click controls must not cancel. The group trial records a
no-click control before takeover and requires the companion's active arm,
generation, destination and aim to remain unchanged, with no cancellation
receipt; this isolation check does not infer companion displacement.

The F2 regression separately pauses an armed compat walk, keeps pumping
until the paused manual click is observed, then resumes and verifies that
the uncancelled carry completes. The panel fixture chooses a pure walk leg
of at most 48 tiles so nearby destinations with long castle detours cannot
consume the unchanged 60-second script deadline. Its second walk clicks
immediately after the production Resume call and requires exactly one
correlated `UserInput` receipt for the carried request. These tests reject
missing LIVE configuration rather than silently passing.

Supply a disposable `HOME` (you own throwaway isolation) holding a writable
copy of a decoded R289 cache snapshot at `$HOME/.274bot/unpack-289`.
`BOT_MANUAL_CLICK_CACHE_SOURCE` must point to a read-only source snapshot,
not to an operator-writable application directory. The tests require that
copied cache, plus the evidence, engine and nav-pack paths below, before
opening a vault. Run from the repository root with the local
R289 engine and an already-built R289 nav pack:

```bash
set -euo pipefail
: "${MANUAL_LIVE_EVIDENCE:?set to a writable evidence directory outside the source tree}"
mkdir -p "$MANUAL_LIVE_EVIDENCE"
LIVE_HOME="$(mktemp -d)"
trap 'rm -rf "$LIVE_HOME"' EXIT
mkdir -p "$LIVE_HOME/.274bot/unpack-289" "$LIVE_HOME/tmp"
: "${BOT_MANUAL_CLICK_CACHE_SOURCE:?set this to a read-only decoded R289 cache snapshot}"
cp -R "$BOT_MANUAL_CLICK_CACHE_SOURCE"/. "$LIVE_HOME/.274bot/unpack-289/"
CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export CARGO_HOME RUSTUP_HOME
export TMPDIR="$LIVE_HOME/tmp"
export LIVE=1
export MANUAL_LIVE_EVIDENCE
export WORLD_ENGINE_DIR="${WORLD_ENGINE_DIR:?set to the local R289 engine directory}"
export WORLD_NAV_PACK="${WORLD_NAV_PACK:?set to the built R289 nav pack}"
export BOT_NAV_BUILD=skip
export BOT_CPU=1
export BOT_LIVE_NAME_PREFIX="${BOT_LIVE_NAME_PREFIX:-mc}"

HOME="$LIVE_HOME" cargo test -p tui --lib manual_click_live_tests -- --ignored --nocapture --test-threads=1
HOME="$LIVE_HOME" cargo test -p panel --lib manual_click_live_tests -- --ignored --nocapture --test-threads=1
```

Each case writes a directory under `MANUAL_LIVE_EVIDENCE` containing the
surface capture (`.txt` for TUI, raw CPU `.argb` for panel) and a matching
JSON receipt with the host probe state. The TUI receipt also stores the
rendered cell buffer. Keep the evidence outside the source tree; remove the
throwaway HOME only after preserving the captures.

Movement-packet proof is separate from the live takeover receipts. Run
`cargo test -p client --test ground_input_composed cpu_ground_input_composed -- --nocapture`
for the CPU draw → human down → deferred terrain pick → `MOVE_GAMECLICK`
path, including menu selection and blocked terrain; run
`cargo test -p client --test walk -- --nocapture` for minimap packets and
open-world-menu dismissal followed by a minimap walk. The panel harness
captures the live CPU game pane, not native window chrome.

## Offline route and memory controls

`cargo run --release -p nav-planner --example route_parity -- PACK OUTPUT_JSON`
records the route corpus; it is not a timing benchmark. Its
`stronghold_middle_booth_abandoned_no_path` case uses the real middle booth
stands at `(2449,3480,1)` and `(2449,3482,1)`, from `(2452,3481,1)`, with
members-only state, no teleports and no danger-zone table. The reverse proof
abandons, but the forward flood can finish with `NoPath` after the old
524,288-node backstop, within the unchanged full node limit.

Use that same case as a separate FLOOR memory control. Apply the identical
memory-only case-selector/fixture patch to comparator and candidate, and
record its SHA-256 for each arm. Keep the timing binaries, timing corpus and
pre-FLOOR five-case gate unchanged. A unit-test pass or an offline corpus row
does not replace the committed-memory measurement.

### Separate NPR proof workload

`tools/perf/npr-proof` is a benchmark-only adapter for the frozen NPR
`proof/original` workload. It does not change `perf_corpus`, its five sensitive
pre-FLOOR cases, or their gate. Report this workload as its own row.

The standard five cases retain their pinned RC comparator. For the proof-only
row, use development-base and candidate packs only when both can exercise the
same proof path. Otherwise, report candidate timing and committed scratch as an
**absolute cost diagnostic, not an A/B or a gate**. Record the structural
absence with source and receipt lines. Never synthesize gates or permissions.

Prepare one standalone package for each explicitly selected source root with
the current observation API:

```bash
python3 tools/perf/npr-proof/prepare.py --source-root /absolute/dev-base-source --output /absolute/dev-base-proof
python3 tools/perf/npr-proof/prepare.py --source-root /absolute/candidate-source --output /absolute/candidate-proof
cargo test --manifest-path /absolute/candidate-proof/Cargo.toml
cargo clippy --manifest-path /absolute/candidate-proof/Cargo.toml --all-targets -- -D warnings
cargo fmt --manifest-path /absolute/candidate-proof/Cargo.toml --all -- --check
cargo build --release --manifest-path /absolute/candidate-proof/Cargo.toml
/absolute/candidate-proof/target/release/npr-proof --pack /absolute/candidate.navpack
```

Use the same preparation, checks and release build for the development-base
package. Both depend on `crates/nav-planner` and use the current
`EvidenceProvider::observe_gate` and two-argument `QuestEvidence::new` APIs.
A source root that lacks this contract fails instead of selecting a fallback.
Preparation seeds the standalone lockfile from that arm's committed workspace
lockfile and records the source hashes.

Each process runs all 299 frozen coordinate pairs in all three original option
groups, in order: **897 searches**, with the original 4,000,000-node limit.
The typed fixture supplies Priest in Peril stage 61 and Nature Spirit stage 1;
unrelated quest evidence remains Unknown. These are explicit test facts, not
live account observations. Each search clock excludes pack decoding, state
cloning, provider attachment and output work. The reported p50/p95 describe a
heterogeneous full-corpus pass, not repeated warm searches of one query.

For a separate committed-memory process, set `MEMORY_WINDOW=1` and use the
existing parent-controlled `MEMORY_BEFORE PID` / `MEMORY_AFTER PID` protocol.
The parent must retain the Linux baseline/reset high-water measurement.
On macOS, the adapter samples `TASK_VM_INFO.phys_footprint` at a nominal 1 ms,
with its worker initialized before baseline. It keeps only peak/count/interval
statistics, so the full long corpus cannot exhaust a retained-sample vector.
The memory window includes per-search state clones and result-buffer commits;
sorting and JSON serialization occur after it. Preserve both arms' source,
pack, fixture, timing and memory receipts. A unit-test pass does not replace
the paired measurement, and the adapter does not authorize a Mac window.


## Live tests

The headless navigation test remains:

```bash
LIVE=1 cargo test -p e2e --test nav_door -- --ignored --test-threads=1
```

`nav_door` opens the Catherby range-house door (1530) during a follow. The
companion closes it once before the walker can cross. The walker must reopen
the door, cross it, and reach (2817,3443,0).

The R289 whole-world and paint checks use registered File scenarios:

- `panel-play --live nav_full --case whole-world`
- `panel-play --live nav_paint_path --case courtyard-paint`
- `panel-play --live nav_diagonal_door --case diagonal-door`

Build `panel-play` with `scenario-luau` and pass the local R289 profile,
engine, nav-pack, nav-flags and catalog options. Leave `BOT_CPU` unset because
these scenarios require the GPU nav-paint view. Use `--evidence PATH` to save
the scenario receipt and captures.

Additional live tests under `crates/e2e/tests`: `nav_gates`, `nav_cart`,
`nav_spirit`, `nav_wildy`, `nav_toll`, `nav_essence`, `nav_elkoy`,
`nav_zanaris`, `nav_collision`, `nav_seers_crabs`. Headed corpus:
`cargo run --release -p panel --bin panel-play -- --live script_nav_routes`.

## Credit

Router/Traveller shape follows the collision + transport graph + Dijkstra shape of the
RuneLite `shortest-path` plugin.
The Rust is our own; no rsmod wasm is vendored. Collision/transport truth
is the Server content, scoped to the 2004 surface.
