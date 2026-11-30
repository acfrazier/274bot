// Generated from host verb tables — do not edit by hand.
// NativeTick Load uses a checked `manifest` export.
// Not a clone of rs2b0t-api.

export type ScriptManifestCapability = 'host-packet-protocol';
export type ScriptManifestSettingType = 'boolean' | 'number' | 'string' | 'string[]' | 'tile';
export interface ScriptManifestTile {
x: number;
z: number;
level: number;
}
export interface ScriptManifestSetting {
type: ScriptManifestSettingType;
default: boolean | number | string | readonly string[] | ScriptManifestTile;
label?: string;
min?: number;
max?: number;
options?: readonly string[];
optionLabels?: Readonly<Record<string, string>>;
group?: string;
showIf?: { key: string; anyOf: readonly string[] };
optionsFrom?: 'loadouts' | 'named-banks';
help?: string;
}
export interface ScriptManifest {
apiVersion: 2;
name: string;
version: string;
author: string;
description: string;
category: string;
tags: readonly string[];
settings: Readonly<Record<string, ScriptManifestSetting>>;
capabilities: readonly ScriptManifestCapability[];
}

/** Readonly raw i32 flags. at requires a finite integer index in [0, length). Negative and non-integers are undefined. */
export interface CollisionFlagsView {
  /** width*height, or 0 when !available. */
  length: number;
  at: (index: number) => number | undefined;
}

/** Posted one-plane collision identity. Retained views stay historical after a later post. */
export interface CollisionView {
  available: boolean;
  base_x: number;
  base_z: number;
  level: number;
  width: number;
  height: number;
  flags: CollisionFlagsView;
}

/** Absolute world tile `{x, z, level}`. */
export interface WorldTile {
  x: number;
  z: number;
  level: number;
}

/** One inventory/bank/equipment/trade row from the posted snapshot. */
export interface ItemRow {
  name: string | null;
  count: number;
  id: number;
  ops: string[];
  noted: boolean;
  cert: number;
  component_id: number;
  /** Container slot when the host has exact item identity. */
  slot?: number;
}

export interface StatRow {
  index: number;
  name: string;
  xp: number;
  base: number;
  effective: number;
}

/** One npc/loc/player/ground row from the posted snapshot. */
export interface SceneEntity {
  index: number;
  id: number;
  name: string | null;
  x: number;
  z: number;
  level: number;
  distance: number;
  health: number;
  max_health: number;
  in_combat: boolean;
  animating: boolean;
  actions: string[];
  reachable: boolean;
  reachable_adj: boolean;
  combat_level: number;
  /** 0 none, 1 npc, 2 player. */
  target_kind: number;
  /** -1 when not facing anyone. */
  target_index: number;
  /** NPC footprint in tiles. <1 means observation absent (old buffer / non-NPC row). Packet-time at last NPC_INFO. */
  size: number;
  /** Path-head network SW x. Valid world 0 is not absence when size>=1. */
  nx: number;
  /** Path-head network SW z. */
  nz: number;
}

/** A packed bank stand (booth loc or teller npc). */
export interface BankStand {
  name: string;
  x: number;
  z: number;
  level: number;
  kind: 'booth' | 'npc';
  op: number;
  choose: string | null;
}

/** Packed bank dest/readiness row from the host. */
export interface BankApproach {
  loc_id: number;
  x: number;
  z: number;
  level: number;
  can_operate: boolean;
  dest_ok: boolean;
  dest_x: number;
  dest_z: number;
  dest_level: number;
}

export interface NearestBooth {
  x: number;
  z: number;
  level: number;
  id: number;
  name: string;
  op: string;
}

export interface ChatOption {
  text: string;
  /** Exact BUTTON_OK component identity. */
  comId: number;
}

/** Native on/off component identity for one toggle. */
export interface ToggleControls {
  onComId: number;
  offComId: number;
}

/** One native quest-tab row with its Rust-resolved coarse status. */
export interface QuestStatusRow {
  name: string;
  status: 'notStarted' | 'inProgress' | 'complete' | 'unknown';
  /** The row's walked TYPE_TEXT id (its click target). Omitted on an old buffer: the row has no target, and 0 is a real id. */
  component_id?: number;
}

/** Posted reach window metadata. Packed bits are not materialized; use api.walkable / canStep / canReach. */
export interface ReachQueryView {
  available: boolean;
  base_x: number;
  base_z: number;
  level: number;
  width: number;
  height: number;
}

export interface VarpRow {
  index: number;
  value: number;
}

export interface CombatStyleButton {
  mode: number;
  label: string;
  component_id: number;
}

export interface SideTabIface {
  index: number;
  id: number;
}

export interface ChatLine {
  seq: number;
  text: string;
}

export interface MakeButton {
  qty: number;
  comId: number;
}

export interface MakeProduct {
  object_id: number;
  name: string;
  buttons: MakeButton[];
}

/**
 * Walk/nav opt-ins for packed nav (`Traveller` / `ScriptWalkArm`).
 * All default off.
 */
export interface FindOptions {
  /** Allow packed-nav teleports (default off). */
  allow_teleports?: boolean;
  /**
   * Allow routes that enter or land in the wilderness zone.
   * Default off — nav refuses wilderness tiles without this opt-in.
   */
  allow_wilderness?: boolean;
  /** Latch a host BankBudget session when true. */
  allow_bank_fetch?: boolean;
}

/** Orbit camera read from the posted snapshot (`camera_yaw` / `camera_pitch`). */
export interface Camera {
  /** Follow-camera yaw. */
  yaw: number;
  /** Follow-camera pitch. */
  pitch: number;
  /** Orbit target yaw (`CameraView::orbit_yaw`). */
  orbit_yaw: number;
}

/** One shop stock row when `shop_open` is true. */
export interface ShopStockRow {
  name: string;
  count: number;
}

/** The PLAYER_INFO snapshot posted into an isolate. Delta posts omit unchanged fields. */
export interface Snapshot {
  /** Always carried; other fields are delta-posted. */
  tick: number;
  here: WorldTile | null;
  ingame: boolean;
  inv: ItemRow[];
  inv_size: number;
  stats: StatRow[];
  booths: WorldTile[];
  nearest_booth: NearestBooth | null;
  banks: BankStand[];
  bank: ItemRow[];
  bank_side: ItemRow[];
  bank_open: boolean;
  bank_loaded: boolean;
  /** Open/close session identity for bank actions; item updates do not change it. */
  bank_generation: number;
  /** Open bank item packet generation; -1 while closed. Not an action session identity. */
  bank_snapshot_generation: number;
  count_dialog_open: boolean;
  withdraw_x_result_seq: number;
  withdraw_x_result: boolean;
  bank_op_result_seq: number;
  bank_op_result: boolean;
  bank_note_on: number;
  bank_note_off: number;
  /** 2 = 3D ready. */
  scene_state: number;
  weight: number;
  /** Orbit camera yaw. */
  camera_yaw: number;
  /** Orbit camera pitch. */
  camera_pitch: number;
  /** Whether packed nav last armed with `allow_teleports`. */
  teleports_enabled: boolean;
  self_slot: number;
  trade_offer_open: boolean;
  trade_confirm_open: boolean;
  trade_partner: string | null;
  trade_mine: ItemRow[];
  trade_theirs: ItemRow[];
  trade_side: ItemRow[];
  trade_accept_id: number;
  trade_decline_id: number;
  shop_open: boolean;
  shop_stock: ShopStockRow[];
  reach: ReachQueryView;
  hold: boolean;
  ours: boolean;
  /** Packet-time NPC_INFO rows. Copy if retaining past this tick. size<1 is unavailable, not a synthetic 1. */
  npcs: SceneEntity[];
  locs: SceneEntity[];
  players: SceneEntity[];
  ground: SceneEntity[];
  equipment: ItemRow[];
  chat_open: boolean;
  chat_continue: boolean;
  chat_text: string | null;
  chat_options: ChatOption[];
  side_tab: number;
  varps: VarpRow[];
  combat_styles: CombatStyleButton[];
  run_energy: number;
  run_enabled: boolean;
  retaliate_enabled: boolean;
  retaliate_controls: ToggleControls | null;
  quest_statuses: QuestStatusRow[] | null;
  npc_boxes: { index: number; points: { x: number; y: number }[] }[] | null;
  my_name: string | null;
  in_combat: boolean;
  animating: boolean;
  main_modal_id: number;
  /** The main modal's paired TYPE_TEXT walk: `root` is the same integer `main_modal_id` carries, `texts` is its walk order with colour tags intact. `{ root: -1, texts: [] }` is an observed closed modal. Omitted: the post did not carry the pair (keep the last one). */
  main_modal_texts?: { root: number; texts: string[] };
  chat_modal_id: number;
  make_products: MakeProduct[];
  side_tab_ifaces: SideTabIface[];
  spell_buttons: CombatStyleButton[];
  chat_lines: ChatLine[];
}

/** The per-tick host handle (`__rs2b0t_host`) Compat scripts queue onto. */
export interface HostHandle {
  tick: number;
  snapshot: Snapshot;
  /** Interact queue drained by the host after each tick. */
  interact: InteractReq[];
  /** Guardian hold gate (read-only). */
  hold: boolean;
  /** Guardian claim (read-only). */
  ours: boolean;
}

/** One interact queued on the host handle; dispatched through the slot Driver. */
export type InteractReq =
  | { op: 'open-booth'; x: number; z: number; level: number; id: number; name?: string | null; action?: string | null}
  | { op: 'open-stand'; x: number; z: number; level: number; kind: string; name?: string | null; stand_op?: number | null; choose?: string | null}
  | { op: 'walk'; x: number; z: number; level: number; allow_teleports?: boolean; allow_wilderness?: boolean; allow_bank_fetch?: boolean; request_id?: number}
  | { op: 'walk-near'; x: number; z: number; level: number; radius: number; allow_teleports?: boolean; allow_wilderness?: boolean; allow_bank_fetch?: boolean; request_id?: number}
  | { op: 'walk-nearest-bank'}
  | { op: 'inspect-route'; x: number; z: number; level: number; from_x: number; from_z: number; from_level: number; allow_teleports?: boolean; allow_wilderness?: boolean; allow_bank_fetch?: boolean; avoid?: Array<{ minX: number; maxX: number; minZ: number; maxZ: number; level?: number }>; max_expansions?: number; request_id?: number}
  | { op: 'walk-to'; x: number; z: number; level: number}
  | { op: 'deposit'; name: string}
  | { op: 'withdraw'; name: string; action: string}
  | { op: 'withdraw-x'; name: string; count: number; bank_item_id: number; lands_as_id: number; action: string; bank_generation: number}
  | { op: 'held'; name: string; action: string}
  | { op: 'inv-button'; id: number; slot: number; component: number; operation: number; bank_generation?: number}
  | { op: 'puzzle-move'; id: number; slot: number; component: number; generation: number}
  | { op: 'shop-button'; kind: string; name: string; id: number; slot: number; component: number; chunk: number}
  | { op: 'make-panel'; id: number; slot: number; component: number; operation: number}
  | { op: 'close'}
  | { op: 'npc'; name: string; action: string; index?: number | null}
  | { op: 'loc'; x: number; z: number; level: number; action: string; id?: number | null}
  | { op: 'obj'; x: number; z: number; level: number; name?: string | null; action: string; id?: number | null}
  | { op: 'player'; name: string; action: string}
  | { op: 'use-on'; name: string; kind: string; target_name?: string | null; x: number; z: number; level: number; index?: number | null; source_item_id?: number | null; source_item_slot?: number | null; target_item_id?: number | null; target_item_slot?: number | null}
  | { op: 'use-widget-on'; component_id: number; kind: string; target_name?: string | null; x: number; z: number; level: number; index?: number | null}
  | { op: 'continue'; component_id?: number}
  | { op: 'answer'; option: number}
  | { op: 'answer-count'; value: number}
  | { op: 'if-button'; component_id: number}
  | { op: 'close-modal'}
  | { op: 'side-tab'; tab: number}
  | { op: 'wear'; name: string; id?: number; slot?: number}
  | { op: 'unequip'; name: string}
  | { op: 'set-run'; on: boolean}
  | { op: 'set-retaliate'; on: boolean}
  | { op: 'set-note-mode'; on: boolean}
  | { op: 'set-camera-yaw'; yaw: number}
  | { op: 'note-progress'}
  | { op: 'loop-settled'}
  | { op: 'wait-enqueued'}
  | { op: 'wait-settled'}
  | { op: 'recovery-anchor'; x: number; z: number; level: number}
  | { op: 'recovery-anchor-none'}
  | { op: 'key'; down: boolean; key: string; code?: string}
  | { op: 'key-gesture'; key: 'ArrowLeft' | 'ArrowRight' | 'ArrowUp' | 'ArrowDown'; duration_ms: number}
  | { op: 'mouse'; down: boolean; x: number; y: number; button?: number};

/** Host-owned snapshot fields exposed on NativeApi.snapshot. Delta posts omit unchanged fields. Do not mutate; valid until the next tick. */
export interface NativeSnapshot {
  ingame: boolean;
  here: WorldTile | null;
  inv: ItemRow[];
  /** 0 while the inv tab is tutorial-locked. */
  inv_size: number;
  stats: StatRow[];
  bank: ItemRow[];
  bank_side: ItemRow[];
  bank_open: boolean;
  bank_loaded: boolean;
  /** Pass this into withdraw-x. A changed generation is stale, not exhaustion. */
  bank_generation: number;
  /** Open bank item packet generation; -1 while closed. Not an action session identity. */
  bank_snapshot_generation: number;
  banks: BankStand[];
  nearest_booth: NearestBooth | null;
  bank_approaches: BankApproach[];
  count_dialog_open: boolean;
  /** The posted piece container. component_id -1 is a closed board, not a missing one. Rows are that widget's own sparse ItemRows. */
  puzzle_board: { component_id: number; size: number; items: ItemRow[] };
  /** Pass this into puzzle-move. A changed generation is stale, not a solved board. */
  puzzle_board_generation: number;
  withdraw_x_result_seq: number;
  withdraw_x_result: boolean;
  bank_op_result_seq: number;
  bank_op_result: boolean;
  /** Monotonic slot-local qualifying movement intent; independent of whether a walk outcome exists. */
  user_move_intent_seq: number;
  walk_outcome_seq: number;
  walk_outcome_generation: number;
  walk_outcome_failed: boolean;
  walk_outcome_x: number;
  walk_outcome_z: number;
  walk_outcome_level: number;
  walk_outcome_radius: number;
  walk_outcome_allow_teleports: boolean;
  walk_outcome_request_id: number;
  /** Cancellation reason for the latest correlated walk outcome; reset with its next outcome. */
  walk_outcome_cancel_reason: 'none' | 'user-input';
  /** Latest select-only completion; fallback is not a reachability proof. */
  bank_selection: { request_id: number; generation: number; kind: 'near' | 'reachable' | 'fallback' | 'none'; bank: BankLocation | null } | null;
  route_inspect_seq: number;
  route_inspect_generation: number;
  route_inspect_request_id: number;
  route_inspect_ok: boolean;
  route_inspect_reason: string;
  route_inspect_bank_planned: boolean;
  route_inspect_ticks: number;
  route_inspect_hops: Array<{ kind: string; locId: number; locName: string; action: string; option: number; from: WorldTile; to: WorldTile; ticks: number }>;
  route_inspect_prev_seq: number;
  route_inspect_prev_generation: number;
  route_inspect_prev_request_id: number;
  route_inspect_prev_ok: boolean;
  route_inspect_prev_reason: string;
  route_inspect_prev_bank_planned: boolean;
  route_inspect_prev_ticks: number;
  route_inspect_prev_hops: Array<{ kind: string; locId: number; locName: string; action: string; option: number; from: WorldTile; to: WorldTile; ticks: number }>;
  route_inspect_running_id: number;
  route_inspect_pending_id: number;
  route_inspect_accepted_id: number;
  route_inspect_replaced_id: number;
  route_inspect_replaced_prev_id: number;
  /** Latest registered token the host could not reserve. Not a ring terminal. */
  route_inspect_refused_id: number;
  route_inspect_refused_id_2: number;
  route_inspect_refused_id_3: number;
  /** Host unobserved obligation count. Advisory; may lag the next drain. */
  route_inspect_unobserved: number;
  /** One current-plane raw i32 grid. flags.at is indexed lx*height+lz. 0 is clear, not absent. */
  collision: CollisionView;
  /** Packet-time NPC_INFO rows. Copy if retaining past this tick. size<1 is unavailable, not a synthetic 1. */
  npcs: SceneEntity[];
  /** 0 none, 1 npc, 2 player. Packet-time local face. */
  self_target_kind: number;
  /** -1 when kind is 0. 0 is a legal NPC index. */
  self_target_index: number;
  /** Live API gather session; null when none. */
  gather: GatherSession | null;
  /** Live API combat session; null when none. */
  combat: CombatSession | null;
}

/** Typed settings access over the per-identity host bag. */
export interface NativeSettings {
  str(name: string, fallback?: string): string;
  num(name: string, fallback?: number): number;
  bool(name: string, fallback?: boolean): boolean;
  list(name: string, fallback?: readonly string[]): readonly string[];
  tile(name: string, fallback?: WorldTile | null): WorldTile | null;
}

/** Recording paint frame. end() publishes the host overlay. */
export interface NativePaintFrame {
  title(text: string): NativePaintFrame;
  row(...cols: Array<string | number>): NativePaintFrame;
  gap(): NativePaintFrame;
  end(): void;
}

export interface NativePaint {
  begin(opts?: { accent?: string }): NativePaintFrame;
}

/** Supported v2 request ops. Unknown op throws `not impl: request.<op>`. Returns void; completion is later snapshot seqs. */
export type NativeOp =
  | { op: 'held'; name: string; action: string}
  | { op: 'open-booth'; x: number; z: number; level: number; id: number; name?: string; action?: string}
  | { op: 'open-stand'; x: number; z: number; level: number; kind: string; name?: string; stand_op?: number; choose?: string}
  | { op: 'close'}
  | { op: 'set-note-mode'; on: boolean}
  | { op: 'deposit'; name: string}
  | { op: 'withdraw'; name: string; action: string}
  | { op: 'withdraw-x'; name: string; count: number; bank_item_id: number; lands_as_id: number; action: string; bank_generation: number}
  | { op: 'puzzle-move'; id: number; slot: number; component: number; generation: number}
  | { op: 'walk'; x: number; z: number; level: number; allow_teleports?: boolean; allow_wilderness?: boolean; allow_bank_fetch?: boolean; request_id?: number}
  | { op: 'walk-near'; x: number; z: number; level: number; radius: number; allow_teleports?: boolean; allow_wilderness?: boolean; allow_bank_fetch?: boolean; request_id?: number}
  | { op: 'walk-nearest-bank'}
  | { op: 'inspect-route'; from: WorldTile; to: WorldTile; allow_teleports?: boolean; allow_wilderness?: boolean; allow_bank_fetch?: boolean; avoid?: Array<{ minX: number; maxX: number; minZ: number; maxZ: number; level?: number }>; max_expansions?: number; request_id?: number};

export type HelperResult<T> =
  | { ok: true; value: T }
  | { ok: false; error: string };

/** prayerClear walk counts. timed_out may be nonzero; that is not all-off success. */
export interface PrayerClearCounts {
  clicked: number;
  timed_out: number;
}

/** Caller-supplied carry row. Omitted qty defaults to 1 on loadout helpers. */
export interface LoadoutCarry {
  item: string;
  qty?: number;
}

/** Caller-supplied loadout. Not a NativeSnapshot field. */
export interface LoadoutInput {
  name?: string;
  worn?: Record<string, string>;
  carry?: LoadoutCarry[];
  unassigned?: string[];
}

/** Recommended flask form. short is present on plannedPotions values. */
export interface PotionPlan {
  skill: string;
  short?: string;
  flask: string;
  doses: string[];
  want: number;
}

export interface RangeLoadout {
  weapon: string;
  projectile: string;
  thrown: boolean;
}

export interface GatherId {
  alias: string;
  id: number;
}

/** Why a gathering fact is not complete: a machine code and the content spans (`file:first-last`) behind it. */
export interface GatherGap {
  code: string;
  sources: string[];
}

/** A gathering fact beside its completeness. `known` is a complete set, `partial` keeps the rows found and says what is missing, `unknown` has no rows and no claim of emptiness. */
export type GatherCell<T> =
  | { state: 'known'; value: T }
  | { state: 'partial'; value: T; gaps: GatherGap[] }
  | { state: 'unknown'; gaps: GatherGap[] };

export interface GatherGate {
  skill: number;
  level: number;
}

/** Source-derived respawn scaling: the raw content value and the tick bounds the scale rule gives it. */
export interface GatherRespawn {
  raw: number;
  scale: GatherCell<{ rule: string; min_ticks: number; max_ticks: number; sources: string[] }>;
  source: string;
}

/** One interactable entity of a method. Respawn belongs to the target; `null` inside `known` means no respawn applies. */
export interface GatherTargetRow {
  kind: 'loc' | 'npc';
  id: number;
  alias: string | null;
  op: number;
  class: 'resource' | 'depleted' | 'hazard' | 'unclassified';
  respawn: GatherCell<GatherRespawn | null>;
}

export interface GatherRequirementRow {
  id: string;
  source: string;
  kind: string;
  skill?: number;
  level?: number;
}

/** One gathering method: a woodcutting tree kind, a mining rock kind, or one fishing option of one spot type. */
export interface GatherMethodRow {
  id: string;
  skill: 'woodcutting' | 'mining' | 'fishing';
  resource_key: string | null;
  resources: string[];
  op: { slot: number; label: string } | null;
  loc_ids: GatherId[];
  npc_ids: GatherId[];
  empty_ids: GatherId[];
  hazard_ids: GatherId[];
  unclassified_ids: GatherId[];
  targets: GatherCell<GatherTargetRow[]>;
  products: GatherCell<Array<GatherId & { level: number }>>;
  tools: GatherCell<Array<GatherId & { use_gate: GatherGate | null; wield_gate: GatherGate | null }>>;
  consumes: GatherCell<Array<GatherId & { count: number }>>;
  requirements: GatherCell<GatherRequirementRow[]>;
  placements: GatherCell<{ count: number }>;
  qualification: 'complete' | 'partial';
}

/** One gap in the loaded pin's gathering facts: an incomplete method cell (`partial`/`unknown`) or an entity content could not classify (`unclassified`). */
export interface GatherCoverageRecord {
  class: 'partial' | 'unknown' | 'unclassified';
  code: string;
  sources: string[];
  method?: string;
  cell?: string;
  skill?: string;
  kind?: 'loc' | 'npc';
  id?: number;
  alias?: string | null;
}

/** One world placement of a method's resource target. `plane` is the placement's level; `spot` is the cursor form of its catalog-local id. */
export interface GatherPlacementRow {
  spot: string;
  method: string;
  kind: 'loc' | 'npc';
  id: number;
  alias: string | null;
  loc_id?: number;
  npc_id?: number;
  x: number;
  z: number;
  plane: number;
  width: number;
  length: number;
  movement: GatherCell<SceneRegionInput | null>;
  source: string;
}

/** One bounded page of placements in ascending id order. `next` resumes after the last row when `truncated`; `resource_ids` names the resource targets of the matched methods, not the hit list. `qualification: 'unknown'` carries no rows and says why in `gaps`. */
export interface GatherPlacementResult {
  rows: GatherPlacementRow[];
  truncated: boolean;
  next: string | null;
  resource_ids: GatherId[];
  qualification: 'complete' | 'unknown';
  gaps?: Array<{ method: string; gap: GatherGap }>;
}

export interface QuestSkillGate {
  skill: string;
  level: number;
}

export interface QuestItemAlias {
  alias: string;
  quantity: number | null;
  kind: string;
}

/** Requirements on the identity row. Qualification stays partial. */
export interface QuestRequirements {
  qualification: string;
  skills: QuestSkillGate[];
  items: QuestItemAlias[];
  empty_must_have: boolean;
  unknown_as_satisfied: boolean;
}

/** Landed identity row. complete is the constant, not a range. */
export interface QuestIdentityRow {
  id: string;
  component: string;
  display: string;
  varp: string;
  varp_id: number;
  complete: number;
  quest_points: number;
  unknown_sides: string[];
  requirements: QuestRequirements;
}

/** One landed trail membership row. `access` is present only on the one bounded inclusion. */
export interface ClueRow {
  alias: string;
  id: number;
  role: string;
  /** Raw param lines, in file order. Values are never coerced. */
  params: Array<{ key: string; value: string }>;
  access?: 'constrained';
}

/** Caller numbers only. Absent fields default; a present wrong type is invalid-args. */
export interface PackPlanInput {
  hostWant?: number;
  heldFood?: number;
  freeSlots?: number;
  reserveSlots?: number;
  perCast?: number;
  weaponName?: string;
  weaponInBackpack?: boolean;
  weaponEquipped?: boolean;
  casketAlias?: string;
}

/** `runeTarget`, `weaponNeeded`, and `rewardSlots` only when the caller asked for them. */
export interface PackPlanTargets {
  coordToolSlots: 3;
  teleportCasts: 20;
  food: number;
  runeTarget?: number;
  weaponNeeded?: boolean;
  rewardSlots?: number;
}

/** Caller-supplied one-level box. Not a plane and not a radius form. */
export interface SceneRegionInput {
  min_x: number;
  min_z: number;
  max_x: number;
  max_z: number;
  level: number;
}

/** Copied collision bounds. Collision flags stay on the snapshot page. */
export interface SceneBounds {
  available: boolean;
  base_x: number;
  base_z: number;
  level: number;
  width: number;
  height: number;
}

/** Historical posted row copy. Not the live entity: no index, name, or nested tile. */
export interface SceneProjectionRow {
  id: number;
  x: number;
  z: number;
  level: number;
  actions: string[];
}

/** One posted scene vector. as_of_sequence is snapshot.tick. */
export interface SceneProjection {
  as_of_sequence: number;
  scene: SceneBounds;
  rows: SceneProjectionRow[];
  truncated: boolean;
}

export interface BankLocation {
  name: string;
  tile: WorldTile;
  approach?: WorldTile;
  requires?: { skill?: { name: string; level: number }; quest?: string; setting?: string };
  access?: { name: string; op: string; openFirst?: { name: string; op: string } };
  npcAccess?: { name: string; op: string; choose?: string };
}

/** Public JS API v2 handle. Explicit `export const apiVersion = 2` only. */
export interface NativeApi {
  readonly tick: number;
  /** Host-owned, delta-merged. Read only. Do not mutate; copy if retaining. */
  readonly snapshot: NativeSnapshot;
  readonly settings: NativeSettings;
  log(message: string): void;
  stop(reason?: string): void;
  readonly paint: NativePaint;
  request(op: NativeOp): void;
  /** Isolate-owned inspect token. Pair with request inspect-route request_id, or query inspectSettled/inspectValue. Caller-invented ids never consume host jobs; 0 is snapshot-only preview. */
  inspectBegin(opts: { from: WorldTile; to: WorldTile; allow_teleports?: boolean; allow_wilderness?: boolean; allow_bank_fetch?: boolean; avoid?: Array<{ minX: number; maxX: number; minZ: number; maxZ: number; level?: number }>; timeout_ms?: number; maxExpansions?: number }): number;
  inspectSettled(token: number): boolean;
  inspectValue(token: number): { ok: boolean; reason: string; bankPlanned: boolean; ticks: number; terminal: WorldTile | null; hops: Array<{ kind: string; locId: number; locName: string; action: string; option: number; from: WorldTile; to: WorldTile; ticks: number }>; request_id: number } | null;
  prayerPoints(): HelperResult<number>;
  prayerMax(): HelperResult<number>;
  prayerFull(): HelperResult<boolean>;
  prayerKnown(input: { name: string }): HelperResult<boolean>;
  prayerAvailable(input: { name: string }): HelperResult<boolean>;
  prayerActive(input: { name: string }): HelperResult<boolean>;
  /** Named async private-lifecycle exception. Final HelperResult only; callers never see Step.
   * Before: a second Set/Clear overwrote the private pump and could hang the first Promise; a sync tick that did not return that Promise did not advance it.
   * After: a second Set/Clear while one operation is already admitted returns `{ok:false, error:'busy'}` without begin/click. The admitted operation keeps ownership and must settle. Sequential `await` is the preferred example; fire-and-forget still progresses on later eligible NativeTicks. Additional public error: `busy`.
   */
  prayerSet(input: { name: string; on: boolean }): Promise<HelperResult<boolean>>;
  /** Completes the 15-row walk. timed_out may be nonzero; LIVE later requires all off. Same busy refuse as prayerSet. */
  prayerClear(): Promise<HelperResult<PrayerClearCounts>>;
  /** Select without moving. Omitted allow_wilderness permits wilderness only for Mage Arena when the account allows it. False forbids it for all routes; true permits it. Zanaris requires Lost City. Legacy bank flags are ignored. An air fallback does not prove reachability. */
  bankNearestReachable(input?: { from?: WorldTile; allow_wilderness?: boolean; use_mage_bank?: boolean; use_zanaris_bank?: boolean }): Promise<HelperResult<BankLocation | null>>;
  foodCount(input: { items: ItemRow[]; foodName: string }): HelperResult<number>;
  foodHealAmount(input: { foodName: string }): HelperResult<number>;
  combatKeepNames(input: { food: string; style?: string; spell?: string; ammo?: string; weapon?: string; extra?: string[] }): HelperResult<string[]>;
  runesPerCast(input: { spellName: string; wielded: string[] }): HelperResult<Array<{ rune: string; count: number }> | null>;
  escapeRunesFor(input: { id: string }): HelperResult<{ runes: Array<{ rune: string; count: number }>; level: number; label: string }>;
  /** Sync fact read. Omitted input or `{}` omits the skill. `coverage` lists every incomplete fact of the loaded pin, whatever the skill filter. Not a Promise and not a request op. */
  gatherMethods(input?: { skill?: string }): HelperResult<{ rows: GatherMethodRow[]; coverage: GatherCoverageRecord[] }>;
  /** Sync resource-key read (wood/ore key or fish item alias). Zero matches is unknown-resource, not an empty rows list. */
  gatherResource(input: { name: string }): HelperResult<{ rows: GatherMethodRow[] }>;
  /** Sync world placements of a resource key inside a required one-level region, ascending by id. Omitted `region` is `missing-region`. `limit` is 1..=64; `after` is a previous page's `next`. Incomplete placement coverage is `qualification: 'unknown'` with no rows, never an empty complete page. Not a Promise and not a request op. */
  gatherPlacements(input: { resource: string; region: SceneRegionInput; limit: number; after?: string }): HelperResult<GatherPlacementResult>;
  /** Sync fact read. Exactly one of name or id, and it must be a string. Not a Promise and not a request op. */
  questIdentity(input: { name: string } | { id: string }): HelperResult<QuestIdentityRow>;
  /** Sync seed-id requirements read. A name field is not a key. Not a Promise and not a request op. */
  questPrereqs(input: { id: string; name?: string }): HelperResult<QuestRequirements>;
  /** Sync landed trail-row read, pure pack arithmetic, pure hard-kit status, the pure keep predicate over caller facts, and the clue machine's begin / one awaited run / retry. `run` is the only Promise and none is a request op; `packPlan`, `hardKit`, and `keep` read no snapshot, inventory, or family, and `retry` is the machine's latch clear — never a connection-boundary reset and never a token abort. */
  clue: { row(input: { id: number } | { alias: string }): HelperResult<ClueRow>; heldStep(): HelperResult<ClueRow>; packPlan(input: PackPlanInput): HelperResult<PackPlanTargets>; hardKit(input: { attack: number; lostCity: boolean; items: { id: number; count: number }[] }): HelperResult<{ status: 'ready' }>; keep(input: { name: string; extra?: string[] }): HelperResult<{ keep: boolean }>; begin(input?: object): HelperResult<{ token: number }>; run(input: { token: number }, hooks?: ClueHooks): Promise<ClueOutcome>; retry(): HelperResult<{ cleared: true }> };
  /** Sync posted-loc copy. Historical copy, not live. Not a Promise and not a request op. */
  sceneLocs(input: { ids: number[]; limit: number; region?: SceneRegionInput }): HelperResult<SceneProjection>;
  /** Sync posted-npc copy. actions is required: omitted is not match-any. Historical copy, not live. Not a Promise and not a request op. */
  sceneNpcs(input: { types: number[]; actions: string[]; limit: number; region?: SceneRegionInput }): HelperResult<SceneProjection>;
  /** Sync posted-tab status copy. A missing page is snapshot-unavailable and a null tab is quest-tab-unbound. Not a Promise and not a request op. */
  questStatus(input: { name: string }): HelperResult<{ status: 'notStarted' | 'inProgress' | 'complete' | 'unknown'; as_of_sequence: number }>;
  /** Sync owned-root begin. Admits one posted quest row and returns its token without clicking; refusals include `invalid-args`, unavailable/unbound scene data, an unknown quest, an occupied modal, `busy`, `stale`, and `frozen`. */
  questJournalBegin(input: { name: string }): HelperResult<{ token: number }>;
  /** One awaited run. Rust clicks the admitted row, acquires its exact modal, returns its lines, and closes only that modal inside a bounded observation window. */
  questJournalRun(input: { token: number }): Promise<QuestJournalOutcome>;
  /** Native gathering: the Gatherer card the operator starts from Browse, driven by this script. One session per slot. While a session is live the host owns the slot's foreground: this script's game ops are dropped, not deferred. */
  gather: {
    /** One awaited session. Settles at its terminal (`value.end`). Refused `busy` until the previous session's promise has settled. */
    run(settings?: GatherSettings): Promise<GatherOutcome>;
    /** Ends the live session; its `run` resolves `stopped`. Idempotent. Refused `no-session`. */
    stop(): HelperResult<null>;
  };
  /** Native combat: one fight of the shared Combat machine (the one Quester and Sherlock use), driven by this script. One session per slot, and `busy` while a gather session, progress read or Hunt run is live. While a session is live the host owns the slot's foreground: this script's game ops are dropped, not deferred. */
  combat: {
    /** One awaited fight. Settles once, at its terminal (`value.end`). Refused `busy` until the previous session's promise has settled. */
    fight(request: CombatRequest): Promise<CombatOutcome>;
    /** Ends the live session; its `fight` resolves `stopped` and the host clears only the prayers the bot raised. Idempotent. Refused `no-session`. */
    stop(): HelperResult<null>;
  };
  /** Sync read of the release Path index. Not a Promise and not a request op. */
  questPaths(): HelperResult<{ rows: QuestPathRow[] }>;
  /** One awaited owned progress read: tab colour first; the quiet host journal read only when the colour is in-progress and the released Path has journal rules. */
  questProgress(input: { quest: string }): Promise<QuestProgressOutcome>;
  foodOf(input: { loadout: LoadoutInput | null; fallback: string }): HelperResult<string>;
  gearOf(input: { loadout: LoadoutInput | null }): HelperResult<string[]>;
  suppliesOf(input: { loadout: LoadoutInput | null }): HelperResult<Array<{ item: string; qty: number }>>;
  weaponOf(input: { loadout: LoadoutInput | null; fallback?: string | null }): HelperResult<string | null>;
  rangeLoadoutOf(input: { weapon: string; ammo: string }): HelperResult<RangeLoadout>;
  boostFaded(input: { base: number; effective: number; floor?: number }): HelperResult<boolean>;
  plannedPotions(input: { carry: Array<{ item: string; qty: number }> }): HelperResult<PotionPlan[]>;
  potionToSip(input: { plans: PotionPlan[]; held: number[]; levels: Array<{ skill: string; base: number; effective: number }> }): HelperResult<PotionPlan | null>;
  lineOfSight(input: { from: WorldTile; to: WorldTile; size?: number }): HelperResult<boolean>;
  walkable(input: { tile: WorldTile } | WorldTile): HelperResult<boolean>;
  canStep(input: { from: WorldTile; to: WorldTile }): HelperResult<boolean>;
  canReach(input: { tile: WorldTile; adjacentOk?: boolean; maxSteps?: number }): HelperResult<boolean>;
  /** Hunt Task sessions: `*Begin(site)` keeps the site with a token; `*Validate` is one synchronous read (Rust calls the hook getters and `inArea`); `*Run` awaits one Rust run (walks, ops, waits and retries are the host's). */
  fightBegin(site: HuntSite): HelperResult<{ token: number }>;
  fightValidate(input: HuntToken, hooks?: HuntHooks): HelperResult<boolean>;
  fightRun(input: HuntToken, hooks?: HuntHooks): Promise<HuntOutcome<null>>;
  fightReset(input: HuntToken): HelperResult<null>;
  fightInterruptWatch(input: HuntToken): HelperResult<null>;
  fightBlocksLoot(input: HuntToken, hooks?: HuntHooks): HelperResult<boolean>;
  holdBegin(site: HuntSite): HelperResult<{ token: number }>;
  holdValidate(input: HuntToken, hooks?: HuntHooks): HelperResult<boolean>;
  holdRun(input: HuntToken, hooks?: HuntHooks): Promise<HuntOutcome<null>>;
  retreatBegin(site: HuntSite): HelperResult<{ token: number }>;
  retreatValidate(input: HuntToken, hooks?: HuntHooks): HelperResult<boolean>;
  retreatRun(input: HuntToken, hooks?: HuntHooks): Promise<HuntOutcome<null>>;
  walkspotBegin(site: HuntSite): HelperResult<{ token: number }>;
  walkspotValidate(input: HuntToken, hooks?: HuntHooks): HelperResult<boolean>;
  walkspotRun(input: HuntToken, hooks?: HuntHooks): Promise<HuntOutcome<null>>;
  enterBegin(site: HuntSite): HelperResult<{ token: number }>;
  enterValidate(input: HuntToken, hooks?: HuntHooks): HelperResult<boolean>;
  /** `value`: inside the lair. */
  enterRun(input: HuntToken, hooks?: HuntHooks): Promise<HuntOutcome<boolean>>;
  /** One awaited run; `value`: out of the lair. */
  leaveRun(site: HuntSite, hooks?: HuntHooks): Promise<HuntOutcome<boolean>>;
  /** One awaited run of the Jailer leg alone (corridor walk, kill, take the jail key); `value`: the jail key is held. Not v1 `acquireKey`, which composes leave, the bank stop and up to three Velrak fetches and settles a `KeyState`; v2 composes those legs from `leaveRun`, `bankRun` and `cellRun` itself. */
  keyRun(site: HuntSite, hooks?: HuntHooks): Promise<HuntOutcome<boolean>>;
  /** One awaited run through the jail cell (jail key, unlock, Velrak, back out); `value`: the site's key is held outside the cell. */
  cellRun(site: HuntSite, hooks?: HuntHooks): Promise<HuntOutcome<boolean>>;
  /** One awaited bank trip; `value`: restocked. */
  bankRun(site: HuntSite, opts?: HuntBankOptions, hooks?: HuntHooks): Promise<HuntOutcome<boolean>>;
}

export type HuntToken = { token: number };
export type HuntBox = { minX: number; maxX: number; minZ: number; maxZ: number; level: number };
/** Plain site data. Its area is `boxes`, unless `hooks.inArea` answers. */
export interface HuntSite {
  key: string;
  boxes?: HuntBox[];
  target?: string;
  alsoHunt?: string[];
  safespots?: WorldTile[];
  meleeAnchor?: WorldTile;
  approach?: WorldTile[];
  fireAtRange?: boolean;
  rangedThreat?: boolean;
  bank?: WorldTile | null;
  keyItem?: { name: string; id: number } | null;
  coins?: number | null;
  escapeTeleportId?: string | null;
  walkOut?: WorldTile | null;
  talkGate?: { npc: string; op: string; choose: string; stand: WorldTile } | null;
  feeGate?: { npc: string; op: string; coins: number; stand: WorldTile; entrance?: { locId: number; op: string } | null; paidLine: string; prepaidLine: string } | null;
  gate?: { locId: number; op: string; outside?: WorldTile | null; inside?: WorldTile | null } | null;
  exit?: { locId: number; op: string; stand: WorldTile } | null;
}
/** Bank-trip loadout (the frozen `BankOpts`), merged over the site. Rust owns the defaults: `runeCasts` 150, `runeBuffer` 300, `escapeStock` 2, `ammo` 500, `healTo` 0.9. */
export interface HuntBankOptions {
  withdrawFood?: boolean;
  wear?: string[];
  carry?: string[];
  runeCasts?: number;
  runeBuffer?: number;
  escapeStock?: number;
  ammo?: number;
  potions?: Array<{ flask: string; potion: { doses: string[] }; want: number }>;
  flasks?: Array<{ flask: string; doses: string[]; want: number }>;
  healTo?: number;
}
/** The caller's own hooks, all optional. Getters and notifications are called synchronously by Rust when a decision reads them (a returned promise is `not impl`); `eatOnce`, `armSpecial`, `sustain` and `leave` are awaited. An absent getter reads as its default. */
export interface HuntHooks {
  log?(message: string): void;
  vlog?(message: string): void;
  setStatus?(message: string): void;
  eatOnce?(): boolean | Promise<boolean>;
  armSpecial?(): void | Promise<void>;
  sustain?(): void | Promise<void>;
  /** Replaces the leave run inside `bankRun` / `keyRun` / `cellRun`; `true` when out. */
  leave?(): boolean | Promise<boolean>;
  countBurial?(): void;
  countKill?(): void;
  setSafespotIndex?(index: number): void;
  setTarget?(index: number | null): void;
  pickWeapon?(names: string[]): void;
  parkFor?(reason: string): void;
  countBankTrip?(): void;
  died?(): boolean;
  targetIdx?(): number | null;
  hpFraction?(): number;
  panicHp?(): number;
  retreatHp?(): number;
  hasFood?(): boolean;
  needEat?(): boolean;
  style?(): 'melee' | 'range' | 'mage';
  safespotIndex?(): number;
  buryBones?(): boolean;
  boneName?(): string;
  shieldReady?(): boolean;
  parked?(): boolean;
  leaveByWalk?(): boolean;
  foodName?(): string;
  foodWithdraw?(): number;
  weaponName?(): string;
  ammoName?(): string;
  spellName?(): string;
  keepExtra?(): string[];
  /** The site's area test; replaces `boxes` when present. */
  inArea?(tile: WorldTile): boolean;
}
/** One run's settlement. A hook that throws rejects the promise with that value. `aborted` reasons are the host's. A run the Rust stepper itself gives up on (a KBD site, an unexpected reply, a lost walk) settles `done` with `false` (boolean runs) or `null` (fight/hold/retreat/walkspot), the same as a run that did not get there: treat anything but `done` with `true` as failure, and for the `null` runs prove the result from the scene (the player's tile). */
export type HuntOutcome<T> =
  | { kind: 'done'; value: T }
  | { kind: 'refused'; reason: string }
  | { kind: 'aborted'; reason: 'reset' | 'superseded' | 'terminated' | 'unknown' };
/** Callbacks frozen for one clue run. Rust awaits each returned promise before advancing the machine. */
export interface ClueHooks {
  /** Gates a held step; absent defaults to true. */
  enabled?(): boolean | Promise<boolean>;
  log?(message: string): void | Promise<void>;
  setStatus?(message: string): void | Promise<void>;
}
export type ClueRunValue =
  | { kind: 'yield' | 'done' | 'dead' | 'abandon' | 'guardian-lost'; token: number }
  | { kind: 'aborted'; token: number; reason: string };
/** One clue run's settlement. A hook that throws rejects the promise with that value. */
export type ClueOutcome =
  | { kind: 'done'; value: ClueRunValue }
  | { kind: 'refused'; reason: string }
  | { kind: 'aborted'; reason: 'reset' | 'superseded' | 'terminated' | 'unknown' };
/** The journal machine's terminal value. `as_of_sequence` observed the acquired lines; `closed_as_of_sequence` later proved that exact modal closed. */
export type QuestJournalRunValue =
  | { kind: 'done'; token: number; lines: string[]; root: number; as_of_sequence: number; closed_as_of_sequence: number }
  | { kind: 'aborted'; token: number; reason: string };
export type QuestJournalOutcome =
  | { kind: 'done'; value: QuestJournalRunValue }
  | { kind: 'refused'; reason: string }
  | { kind: 'aborted'; reason: 'reset' | 'superseded' | 'terminated' | 'unknown' };

/** The Gatherer card's own settings schema (crates/script/src/gatherer/settings.rs), rendered row by row. Every key is optional and takes the card default. A malformed object (unknown key, wrong type, non-integer number) is refused `invalid-settings`; a semantic failure is refused `invalid-setting:<field>:<code>` (the card's own keyed ConfigError). */
export interface GatherSettings {
  /** default "Woodcutting" */
  skill?: 'Woodcutting' | 'Mining' | 'Fishing';
  /** default ["normal"], only when its card show-if holds */
  woodcuttingResources?: string[];
  /** default ["copper","tin"], only when its card show-if holds */
  miningResources?: string[];
  /** default "fishing.saltfish.op1", only when its card show-if holds */
  fishingMethod?: string;
  /** default "Best tier", only when its card show-if holds */
  targetPreference?: 'Best tier' | 'Nearest';
  /** default "Off", only when its card show-if holds */
  tickMethod?: 'Off' | 'Knife';
  /** default "Start" */
  location?: 'Start' | 'Site' | 'Auto' | 'Custom';
  /** default "", only when its card show-if holds */
  site?: string;
  /** no card default, only when its card show-if holds */
  customTile?: WorldTile;
  /** 2..64, default 12 */
  radius?: number;
  /** default "Bank" */
  disposition?: 'Power' | 'Bank';
  /** default "Nearest", only when its card show-if holds */
  bank?: 'Nearest';
  /** 1..10000, default 100, only when its card show-if holds */
  baitTarget?: number;
  /** default true */
  buyTools?: boolean;
  /** default "" */
  food?: string;
  /** 0..28, default 0 */
  foodTarget?: number;
  /** 0..99, default 0 */
  eatBelow?: number;
  /** 0..2000000000, default 0 */
  coinTarget?: number;
  /** default "Off" */
  reserveTeleport?: 'Off';
  /** 0..1000, default 0 */
  reserveCasts?: number;
  /** default "Recover" */
  deathPolicy?: 'Stop' | 'Recover';
  /** 0..255, default 2 */
  maxDeaths?: number;
  /** default false */
  allowTeleports?: boolean;
  /** default false */
  allowWilderness?: boolean;
  /** default false */
  allowDangerZones?: boolean;
}

/** The Gatherer's published status, keyed exactly as the card publishes it (gatherer::status::KEYS). `xp_per_hour` is -1 below five minutes elapsed. */
export interface GatherStatus {
  skill: string;
  method: string;
  survival: string;
  phase: string;
  area: string;
  target: string;
  tool: string;
  tick_method: string;
  tick_cycle: number;
  tick_verified: number;
  tick_unobserved: number;
  tick_slips: number;
  tick_lost: number;
  tick_delayed: number;
  tick_paused: number;
  tick_fallbacks: number;
  tick_fallback_failed: number;
  tick_events: number;
  bait: number;
  food: number;
  coins: number;
  yielded: number;
  dropped: number;
  deposited: number;
  trips: number;
  xp: number;
  xp_per_hour: number;
  bank: string;
  bank_seen: string;
  block_reason: string;
  last_progress: number;
  deaths: number;
  recoveries: number;
  recovery_step: number;
  absent: number;
  zone_gated: number;
  excluded_targets: string;
  last_event: string;
}

/** The slot's live API session; `null` when none. Host-owned, read only. */
export interface GatherSession {
  token: number;
  /** 'preparing' while the host prepares the card off-pump; 'running' once installed */
  phase: 'preparing' | 'running';
  /** `null` until the card publishes its first status (preparation and the install tick) */
  status: GatherStatus | null;
}

export interface GatherFailure {
  code: string;
  message: string;
}

export interface GatherCounts {
  yielded: number;
  dropped: number;
  deposited: number;
  trips: number;
  xp: number;
}

/** How a session ended (the `value` of a `done` outcome). `blocked` keeps the slot's retained anchor/counters so the next `run` resumes; `stopped` clears them (operator-Stop semantics). */
export type GatherEnd =
  | { end: 'stopped'; token: number; counts: GatherCounts }
  | { end: 'blocked'; token: number; failure: GatherFailure; counts: GatherCounts }
  | { end: 'refused'; token: number; reason: string }
  | { end: 'failed'; token: number; reason: string; counts: GatherCounts };

export type GatherOutcome =
  | { kind: 'done'; value: GatherEnd }
  | { kind: 'refused'; reason: string }
  | { kind: 'aborted'; reason: 'reset' | 'superseded' | 'terminated' | 'unknown' };

/** What a combat session fights. Exactly one key. `npc` names are selected npc config names (`'cow'`), or display names (`'Chicken'`) matching every attackable npc so named; `npcId` takes npc type ids. `attackers` engages only actors already attacking the bot: it never starts a fight with a player who is not. `player` starts a fight with the named player (the name as the game shows it) where the game allows player combat: the Wilderness and a duel pen. It needs `pvp: true` on the request or the operator's `pvp.start_fights` setting; without either the fight is refused `invalid-setting:target:pvp-not-allowed`. */
export type CombatTarget =
  | { npc: string | string[] }
  | { npcId: number | number[] }
  | { attackers: 'npcs' | 'players' | 'any' }
  | { player: string };

/** One `api.combat.fight` request, mapped onto the native Combat request. Every key but `target` is optional. A malformed object (unknown key, wrong type, non-integer number) is refused `invalid-settings`; a semantic failure is refused `invalid-setting:<field>:<code>`. */
export interface CombatRequest {
  target: CombatTarget;
  /** npc targets only; default 'nearest' */
  pick?: 'nearest' | 'random' | 'lowestHealth';
  /** npc targets only: skip npcs already fighting another player; default true */
  notTargetingOthers?: boolean;
  /** search boxes (1..16) a target must stand in; omitted searches around the bot */
  area?: SceneRegionInput | SceneRegionInput[];
  /** engage radius in tiles, 1..255; default 12 */
  radius?: number;
  /** tiles before an engaged target counts as lost, 1..255; default 20 */
  lostRadius?: number;
  /** default 'melee' */
  style?: 'melee' | 'ranged' | 'magic';
  /** melee only: the attack style to fight in; omitted keeps the current one */
  meleeMode?: 'accurate' | 'aggressive' | 'defensive' | 'controlled';
  /** ranged only; default 'rapid' */
  rangedMode?: 'accurate' | 'rapid' | 'longRange';
  /** magic only: selected spell aliases cast manually in this order; omitted casts the strongest castable spell */
  spells?: string[];
  /** magic only: after the order is exhausted, fall back to the strongest castable spell; default false */
  fallbackSpells?: boolean;
  /** let the bot raise protection (by the attackers' style), offensive prayers and prayer potions; default true. The bot turns off only prayers it raised. The game allows one protection prayer at a time, so raising one switches off a different protection prayer the user had on; the bot does not turn it back on. */
  prayer?: boolean;
  /** eat carried food by the shared HP policy; default true */
  food?: boolean;
  /** drink carried boost, prayer and antifire potions; default true */
  potions?: boolean;
  /** the game's auto-retaliate setting the bot keeps during the fight; default true */
  retaliate?: boolean;
  /** fight budget in game ticks, 1..65535; default 1500 (settles `budget`) */
  budgetTicks?: number;
  /** player targets: opt in to start the fight. The operator's `pvp.start_fights` setting also opts in; a request without either is refused. Fighting back (`attackers`) needs neither; default false */
  pvp?: boolean;
}

/** The live combat card's status. `engaged_index` is -1 when nothing is engaged. */
export interface CombatStatus {
  stage: 'starting' | 'fighting' | 'clearing-prayers';
  engaged_kind: 'npc' | 'player' | 'none';
  engaged_index: number;
}

/** The slot's live combat session; `null` when none. Host-owned, read only. */
export interface CombatSession {
  token: number;
  /** 'preparing' while the host resolves the request off-pump; 'running' once installed */
  phase: 'preparing' | 'running';
  /** `null` until the card publishes its first status */
  status: CombatStatus | null;
}

/** What the Combat machine reported for one fight. `reason` is set only for `aborted`: 'no-food' | 'dragonfire' | 'no-ammo' | 'no-runes' | 'unattackable' | 'safespot-broken' | 'retreated' | 'retreat-failed' | 'prep-failed:<weapon|shield|ammo|staff|arm>' | 'prep-readiness:<combat-root-missing|combat-root-wrong|style-echo-missing>' | 'unresponsive' | 'single-way-blocked' | 'pvp-<no-attack-op|outside-wilderness|opponent-outside|level-range|challenge-area|not-opponent|duel-not-started>'. */
export interface CombatReport {
  end: 'killed' | 'target-gone' | 'no-target' | 'budget' | 'died' | 'aborted';
  reason: string | null;
  /** the engaged npc type, -1 when none */
  npcType: number;
  ticks: number;
  swings: number;
  casts: number;
  damageTaken: number;
  food: number;
  prayerDoses: number;
  boostDoses: number;
  antifireDoses: number;
  protectSwitches: number;
  /** what authorised a fight started with a player: the request's `pvp`, the operator's `pvp.start_fights` setting, or both; `null` for every other fight (an npc, or fighting back) */
  pvpSource: 'request' | 'global' | 'both' | null;
}

/** How a session ended (the `value` of a `done` outcome). `fought`: Combat settled and reported. `interrupted`: a Pause, a death or a reconnect ended the fight before Combat settled it (the bot first cleared only the prayers it raised; death needs no clearing). `refused`: the host refused the request after admission (a name it could not resolve, `busy`, the machine refusing to begin) and nothing was fought. `failed`: a machine error or card panic. Moving the bot by hand mid-fight is never `done`: the seat revokes the session after the same scoped prayer clear, and the promise settles `{ kind: 'aborted', reason: 'user-input' }`. */
export type CombatEnd =
  | { end: 'fought'; token: number; report: CombatReport }
  | { end: 'stopped'; token: number }
  | { end: 'interrupted'; token: number; cause: 'pause' | 'died' | 'reconnect' }
  | { end: 'refused'; token: number; reason: string }
  | { end: 'failed'; token: number; reason: string };

/** A top-level `refused` is a synchronous refusal before any session (`invalid-args`, `invalid-settings`, `invalid-setting:<field>:<code>`, `busy`); `done` with `end: 'refused'` is a host refusal after the session was admitted. `aborted` with reason `user-input` is a manual move that ended a live fight (and `reset`, `superseded`, `terminated` or `unknown` for the session-level aborts). */
export type CombatOutcome =
  | { kind: 'done'; value: CombatEnd }
  | { kind: 'refused'; reason: string }
  | { kind: 'aborted'; reason: 'reset' | 'superseded' | 'terminated' | 'user-input' | 'unknown' };

/** One released quest path from the Quester release index; stages and journal availability come from its Path document, draft status from the release index. */
export interface QuestPathRow {
  id: string;
  display: string;
  journal: boolean;
  draft: boolean;
  stages: string[];
}

/** Three-valued truth used by progress rows and their flags. */
export type Truth3 = 'true' | 'false' | 'unknown';

/** A resolved value or the content gap behind an unknown one. */
export type Known<T> =
  | { state: 'known'; value: T }
  | { state: 'unknown'; gap: string };

/** One owned quest progress read: tab colour first; the quiet host journal read only when the colour is in-progress and the released Path has journal rules. */
export interface QuestProgressRow {
  quest: string;
  display: string;
  colour: 'notStarted' | 'inProgress' | 'complete' | 'unknown';
  stage: Known<string>;
  complete: Truth3;
  rule: Known<string>;
  flags: Array<{ flag: string; truth: Truth3; count: number | null }>;
  evidence: { run: number; session: number; tick: number; sequence: number };
  journal_read: boolean;
  binding: string;
  role: string | null;
}

/** How a progress read ended (the `value` of a `done` outcome). `refused` carries `unknown-path`, `busy`, `stale`, `cancelled`, `unavailable:<why>` or `failed:<why>` and no row was produced. */
export type QuestProgressEnd =
  | { end: 'done'; token: number; row: QuestProgressRow }
  | { end: 'refused'; token: number; reason: string };

export type QuestProgressOutcome =
  | { kind: 'done'; value: QuestProgressEnd }
  | { kind: 'refused'; reason: string }
  | { kind: 'aborted'; reason: 'reset' | 'superseded' | 'terminated' | 'unknown' };
